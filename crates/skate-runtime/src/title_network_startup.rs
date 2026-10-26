//! Source-scoped title network ownership, separate from the four launch leases.
//! Host work occurs only in observe(), outside ProcessServices ownership.
use super::*;
use crate::{NativeKernel, ServiceCall, ServiceOutput};
use native_platform::network_adapter::{ActiveIpv4Adapter, active_ipv4_adapter};
use std::sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicBool, AtomicU64},
};

const TITLE_CONFIG: [u8; 13] = [13, 1, 4, 32, 16, 16, 4, 32, 64, 2, 3, 8, 2];
static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);
static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);
const POLICY: &str = "Owned native Windows startup references and retained title configuration; requested plaintext transport, secure peers and QoS remain unavailable; no socket, connection or Live session is implied";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TitleNetworkSnapshot {
    pub owner_id: u64,
    pub receiver: u32,
    pub configuration: [u8; 13],
    /// Retained registry obligations, not the process-global Winsock counter.
    pub active_native_leases: usize,
    pub xnet_reference: bool,
    pub wsa_reference: bool,
    pub pending_requests: usize,
    pub reserved_keys: usize,
    pub reserved_secure_peers: usize,
    pub reserved_datagrams: usize,
    pub reserved_streams: usize,
    pub policy: &'static str,
}
#[derive(Clone, Debug, Serialize)]
pub struct TitleNetworkReceipt {
    pub owner_id: u64,
    pub request_id: u64,
    pub receiver: u32,
    pub operation: &'static str,
    pub requested_version: Option<u16>,
    pub negotiated_version: Option<u16>,
    pub highest_version: Option<u16>,
    pub result: u32,
    pub retained_native_references: usize,
    pub guest_output_bytes: usize,
    pub policy: &'static str,
}
struct Binding {
    id: u64,
    module: u32,
    receiver: u32,
}
struct ManagedLease {
    native: Mutex<Option<WinsockLease>>,
    information: WinsockInformation,
    active: AtomicBool,
}
impl ManagedLease {
    fn new(native: WinsockLease) -> Self {
        Self {
            information: native.information(),
            native: Mutex::new(Some(native)),
            active: AtomicBool::new(true),
        }
    }
    fn close(&self) -> io::Result<()> {
        let native = self
            .native
            .try_lock()
            .map_err(|_| io::Error::other("cleanup reference busy"))?
            .take()
            .ok_or_else(|| io::Error::other("cleanup reference retired"))?;
        // The host call has no borrowed title RAM or kernel state. close()
        // captures a cleanup error immediately on this same native thread.
        let result = native.close();
        self.active.store(false, Ordering::Release);
        result
    }
}
pub(super) struct TitleOwner {
    binding: Arc<Binding>,
    config: [u8; 13],
    xnet: Option<Arc<ManagedLease>>,
    wsa: Option<Arc<ManagedLease>>,
    pending: Weak<Ticket>,
    last_cleanup_error: Option<(u32, u32)>,
    // Empty, owned registries enforce the admitted request's finite capacities.
    // They contain no fabricated key, peer, socket or response identity.
    keys: Vec<Option<[u8; 16]>>,
    secure_peers: Vec<Option<()>>,
    datagrams: Vec<Option<()>>,
    streams: Vec<Option<()>>,
}
impl TitleOwner {
    fn new(module: u32, receiver: u32) -> Result<Self, Fault> {
        let id = NEXT_OWNER
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| unavailable(XNET_STARTUP_EX_TARGET))?;
        fn slots<T>(n: usize) -> Result<Vec<Option<T>>, Fault> {
            let mut result = Vec::new();
            result
                .try_reserve_exact(n)
                .map_err(|_| unavailable(XNET_STARTUP_EX_TARGET))?;
            result.resize_with(n, || None);
            Ok(result)
        }
        Ok(Self {
            binding: Arc::new(Binding {
                id,
                module,
                receiver,
            }),
            config: TITLE_CONFIG,
            xnet: None,
            wsa: None,
            pending: Weak::new(),
            last_cleanup_error: None,
            keys: slots(4)?,
            secure_peers: slots(32)?,
            datagrams: slots(4)?,
            streams: slots(32)?,
        })
    }
    fn live(lease: &Option<Arc<ManagedLease>>) -> bool {
        lease
            .as_ref()
            .is_some_and(|x| x.active.load(Ordering::Acquire))
    }
    pub(super) fn recognized(&self, module: u32) -> bool {
        self.binding.module == module
            && self.config == TITLE_CONFIG
            && self.keys.len() == 4
            && self.keys.iter().all(Option::is_none)
            && self.secure_peers.len() == 32
            && self.secure_peers.iter().all(Option::is_none)
            && self.datagrams.len() == 4
            && self.datagrams.iter().all(Option::is_none)
            && self.streams.len() == 32
            && self.streams.iter().all(Option::is_none)
    }
    pub(super) fn snapshot(&self) -> TitleNetworkSnapshot {
        let xnet = Self::live(&self.xnet);
        let wsa = Self::live(&self.wsa);
        TitleNetworkSnapshot {
            owner_id: self.binding.id,
            receiver: self.binding.receiver,
            configuration: self.config,
            active_native_leases: usize::from(xnet) + usize::from(wsa),
            xnet_reference: xnet,
            wsa_reference: wsa,
            pending_requests: usize::from(
                self.pending
                    .upgrade()
                    .is_some_and(|p| p.active.load(Ordering::Acquire)),
            ),
            reserved_keys: self.keys.len(),
            reserved_secure_peers: self.secure_peers.len(),
            reserved_datagrams: self.datagrams.len(),
            reserved_streams: self.streams.len(),
            policy: POLICY,
        }
    }
    pub(super) fn append_references(&self, refs: &mut Vec<NativeStartupReference>) {
        for (route, lease) in [
            (NetworkStartupRoute::TitleXnetStartup, &self.xnet),
            (NetworkStartupRoute::TitleWsa22, &self.wsa),
        ] {
            if let Some(lease) = lease.as_ref().filter(|l| l.active.load(Ordering::Acquire)) {
                refs.push(NativeStartupReference {
                    reference_index: refs.len(),
                    route,
                    requested_version: 0x0202,
                    negotiated_version: lease.information.version,
                    highest_version: lease.information.highest_version,
                });
            }
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operation {
    Xnet,
    Wsa,
    WsaCleanup,
    XnetCleanup,
    LastError,
    Link,
}
impl Operation {
    fn name(self) -> &'static str {
        match self {
            Self::Xnet => "TitleXnetStartup",
            Self::Wsa => "TitleWsa22",
            Self::WsaCleanup => "TitleWsaCleanup",
            Self::XnetCleanup => "TitleXnetCleanup",
            Self::LastError => "TitleWsaGetLastError",
            Self::Link => "TitleObservedLinkActive",
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Context {
    target: u32,
    operation: Operation,
    stack: u32,
    pcr: u32,
    receiver: u32,
    pc: u32,
    lr: u32,
    inputs: Vec<u64>,
}
struct Ticket {
    id: u64,
    active: AtomicBool,
}
pub struct TitleNetworkRequest {
    binding: Arc<Binding>,
    ticket: Arc<Ticket>,
    context: Context,
    call_index: usize,
    cleanup: Option<Arc<ManagedLease>>,
    last_error: Option<u32>,
    baseline: LaunchNetworkSnapshot,
}
enum Observed {
    Startup(io::Result<WinsockLease>),
    Cleanup(io::Result<()>),
    LastError(u32),
    Link(io::Result<ActiveIpv4Adapter>),
}
pub struct TitleNetworkObservation {
    binding: Arc<Binding>,
    ticket: Arc<Ticket>,
    call_index: usize,
    result: Observed,
}
impl TitleNetworkObservation {
    pub fn native_error(&self) -> Option<&io::Error> {
        match &self.result {
            Observed::Startup(x) => x.as_ref().err(),
            Observed::Cleanup(x) => x.as_ref().err(),
            Observed::Link(x) => x.as_ref().err(),
            Observed::LastError(_) => None,
        }
    }
}
impl TitleNetworkRequest {
    pub fn observe(&self) -> TitleNetworkObservation {
        let active = self.ticket.active.load(Ordering::Acquire);
        let retired = || io::Error::other("title network request retired");
        let result = match self.context.operation {
            Operation::Xnet | Operation::Wsa => Observed::Startup(if active {
                WinsockLease::startup(0x0202)
            } else {
                Err(retired())
            }),
            Operation::WsaCleanup | Operation::XnetCleanup => Observed::Cleanup(if active {
                self.cleanup
                    .as_ref()
                    .ok_or_else(retired)
                    .and_then(|l| l.close())
            } else {
                Err(retired())
            }),
            Operation::LastError => {
                Observed::LastError(self.last_error.expect("validated cleanup error ownership"))
            }
            Operation::Link => Observed::Link(if active {
                active_ipv4_adapter()
            } else {
                Err(retired())
            }),
        };
        TitleNetworkObservation {
            binding: Arc::clone(&self.binding),
            ticket: Arc::clone(&self.ticket),
            call_index: self.call_index,
            result,
        }
    }
}
impl Drop for TitleNetworkRequest {
    fn drop(&mut self) {
        self.ticket.active.store(false, Ordering::Release);
    }
}

fn context(machine: &Machine, target: u32) -> Result<Option<Context>, Fault> {
    let startup = matches!(target, XNET_STARTUP_EX_TARGET | WSA_STARTUP_EX_TARGET);
    let cleanup = matches!(
        target,
        0x82d0_8d3c | 0x82d0_8c0c | 0x82d0_8e9c | 0x82d0_8d1c
    );
    if !startup && !cleanup {
        return Ok(None);
    }
    machine.require_known_gprs((1 << 1) | (1 << 13))?;
    let stack = guest_word(machine, 1, target)?;
    let pcr = guest_word(machine, 13, target)?;
    let outer_offset = if target == XNET_STARTUP_EX_TARGET {
        0x68
    } else {
        0x78
    };
    if startup {
        let expected = if target == XNET_STARTUP_EX_TARGET {
            0x8288_df90
        } else {
            0x8288_dfa4
        };
        if machine
            .memory
            .load_u32(GuestAddr(
                stack
                    .checked_add(outer_offset)
                    .ok_or_else(|| unavailable(target))?,
            ))
            .ok()
            != Some(expected)
        {
            return Ok(None);
        }
    }
    if !machine.exclusive_single_thread || !stack.is_multiple_of(16) {
        return Err(unavailable(target));
    }
    let pc = machine.last_pc.ok_or_else(|| unavailable(target))?;
    let lr = canonical_word(machine.ctx.lr, target)?;
    let (op, expected_pc, expected_lr, receiver, inputs) = if target == XNET_STARTUP_EX_TARGET {
        let receiver = canonical_word(
            machine
                .memory
                .load_u64(GuestAddr(stack_output(machine, 0x58, target)?))?,
            target,
        )?;
        if guest_word(machine, 3, target)? != 1
            || guest_word(machine, 4, target)? != stack_output(machine, 0xc0, target)?
            || guest_word(machine, 5, target)? != LAUNCH_SDK_REQUEST
            || machine
                .memory
                .read::<13>(GuestAddr(guest_word(machine, 4, target)?), 1)?
                != TITLE_CONFIG
        {
            return Err(unavailable(target));
        }
        (
            Operation::Xnet,
            0x82c8_01a4,
            0x82c8_01a8,
            receiver,
            machine.ctx.gpr[3..6].to_vec(),
        )
    } else if target == WSA_STARTUP_EX_TARGET {
        let receiver = canonical_word(
            machine
                .memory
                .load_u64(GuestAddr(stack_output(machine, 0x68, target)?))?,
            target,
        )?;
        if guest_word(machine, 3, target)? != 1
            || guest_word(machine, 4, target)? != 0x0202
            || guest_word(machine, 5, target)?
                != receiver
                    .checked_add(16)
                    .ok_or_else(|| unavailable(target))?
            || guest_word(machine, 6, target)? != LAUNCH_SDK_REQUEST
        {
            return Err(unavailable(target));
        }
        machine
            .memory
            .validate_range(GuestAddr(receiver + 16), 400, 4)?;
        (
            Operation::Wsa,
            0x82c8_0404,
            0x82c8_0408,
            receiver,
            machine.ctx.gpr[3..7].to_vec(),
        )
    } else {
        let receiver = if target == 0x82d0_8d1c {
            0
        } else {
            guest_word(machine, 31, target)?
        };
        let (op, pc, lr) = match target {
            0x82d0_8d3c => (Operation::WsaCleanup, 0x82c8_042c, 0x8288_e004),
            0x82d0_8c0c => (Operation::XnetCleanup, 0x82c8_01dc, 0x8288_e01c),
            0x82d0_8e9c => (Operation::LastError, 0x82c8_0680, 0x8288_e010),
            _ => (Operation::Link, 0x82c8_036c, 0x8288_e050),
        };
        if op != Operation::LastError && guest_word(machine, 3, target)? != 1 {
            return Err(unavailable(target));
        }
        (
            op,
            pc,
            lr,
            receiver,
            if op == Operation::LastError {
                Vec::new()
            } else {
                vec![machine.ctx.gpr[3]]
            },
        )
    };
    if pc != expected_pc
        || lr != expected_lr
        || machine.memory.load_u32(GuestAddr(pc))?
            != if startup {
                0x4e80_0421
            } else {
                let delta = target.wrapping_sub(pc) & 0x03ff_fffc;
                0x4800_0000 | delta
            }
    {
        return Err(unavailable(target));
    }
    if op != Operation::Link {
        machine.memory.validate_range(GuestAddr(receiver), 416, 4)?;
        if machine.memory.load_u32(GuestAddr(receiver))? != 0x822b_cf6c
            || (op != Operation::Link
                && machine.memory.read::<1>(GuestAddr(receiver + 12), 1)? != [0])
        {
            return Err(unavailable(target));
        }
    }
    Ok(Some(Context {
        target,
        operation: op,
        stack,
        pcr,
        receiver,
        pc,
        lr,
        inputs,
    }))
}

impl NativeKernel {
    fn validate_title_network_frame(
        &self,
        machine: &Machine,
        context: &Context,
    ) -> Result<(), Fault> {
        let caller = self
            .thread_objects
            .validate_current(machine, context.target)?;
        let bytes = match context.operation {
            Operation::Xnet => 112,
            Operation::Wsa => 128,
            Operation::Link => 96,
            _ => 112,
        };
        self.validate_owned_title_frame(machine, caller, context.stack, bytes, context.target)?;
        if matches!(context.operation, Operation::Xnet | Operation::Wsa) {
            // The original128-byte initializer owns the config at its SP+80.
            // Validate that caller frame too; a mapped span alone is not stack ownership.
            let outer = context
                .stack
                .checked_add(bytes as u32)
                .ok_or_else(|| unavailable(context.target))?;
            self.validate_owned_title_frame(machine, caller, outer, 128, context.target)?;
        }
        Ok(())
    }
    pub fn native_title_network_snapshot(&self) -> Option<TitleNetworkSnapshot> {
        self.launch_network
            .as_ref()?
            .title_owner
            .as_ref()
            .map(TitleOwner::snapshot)
    }
    pub fn begin_title_network_startup(
        &mut self,
        machine: &Machine,
        target: u32,
    ) -> Result<Option<TitleNetworkRequest>, Fault> {
        let Some(context) = context(machine, target)? else {
            return Ok(None);
        };
        let ordinal = match context.operation {
            Operation::Xnet => 80,
            Operation::Wsa => 36,
            Operation::WsaCleanup => 2,
            Operation::XnetCleanup => 52,
            Operation::LastError => 27,
            Operation::Link => 75,
        };
        if !self
            .imports
            .get(&target)
            .is_some_and(|(lib, ord)| lib == "xam.xex" && *ord == ordinal)
        {
            return Err(unavailable(target));
        }
        self.validate_title_network_frame(machine, &context)?;
        let baseline = self
            .launch_network
            .as_ref()
            .ok_or_else(|| unavailable(target))?
            .baseline_snapshot();
        let provider = self
            .launch_network
            .as_mut()
            .ok_or_else(|| unavailable(target))?;
        if provider.leases.len() != 4
            || provider.config != Some(CONFIG)
            || provider.xnet_startups != 2
            || provider.wsa_startups != 2
        {
            return Err(unavailable(target));
        }
        if context.operation == Operation::Xnet
            && provider.title_owner.as_ref().is_none_or(|o| {
                o.snapshot().active_native_leases == 0 && o.snapshot().pending_requests == 0
            })
        {
            provider.title_owner = Some(TitleOwner::new(provider.module.0, context.receiver)?);
        }
        let owner = provider
            .title_owner
            .as_mut()
            .ok_or_else(|| unavailable(target))?;
        if !owner.recognized(provider.module.0)
            || (context.operation != Operation::Link && owner.binding.receiver != context.receiver)
            || owner.snapshot().pending_requests != 0
        {
            return Err(unavailable(target));
        }
        let cleanup = match context.operation {
            Operation::Xnet if !TitleOwner::live(&owner.xnet) && !TitleOwner::live(&owner.wsa) => {
                None
            }
            Operation::Wsa if TitleOwner::live(&owner.xnet) && !TitleOwner::live(&owner.wsa) => {
                None
            }
            Operation::WsaCleanup if TitleOwner::live(&owner.wsa) => owner.wsa.clone(),
            Operation::XnetCleanup
                if TitleOwner::live(&owner.xnet) && !TitleOwner::live(&owner.wsa) =>
            {
                owner.xnet.clone()
            }
            Operation::LastError
                if owner
                    .last_cleanup_error
                    .is_some_and(|(pcr, _)| pcr == context.pcr) =>
            {
                None
            }
            Operation::Link if TitleOwner::live(&owner.xnet) && TitleOwner::live(&owner.wsa) => {
                None
            }
            _ => return Err(unavailable(target)),
        };
        self.calls.try_reserve(1).map_err(|_| unavailable(target))?;
        let id = NEXT_REQUEST
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |x| x.checked_add(1))
            .map_err(|_| unavailable(target))?;
        let ticket = Arc::new(Ticket {
            id,
            active: AtomicBool::new(true),
        });
        owner.pending = Arc::downgrade(&ticket);
        let request = TitleNetworkRequest {
            binding: Arc::clone(&owner.binding),
            ticket,
            context,
            call_index: self.calls.len(),
            cleanup,
            last_error: owner.last_cleanup_error.map(|(_, e)| e),
            baseline,
        };
        let mut outputs = Vec::new();
        outputs.try_reserve(1).map_err(|_| unavailable(target))?;
        self.calls.push(ServiceCall {
            library: "xam.xex".into(),
            ordinal,
            target,
            arguments: request
                .context
                .inputs
                .iter()
                .map(|v| Some(*v as u32))
                .collect(),
            result: None,
            completed: false,
            outputs,
        });
        Ok(Some(request))
    }
    pub fn complete_title_network_startup(
        &mut self,
        machine: &mut Machine,
        request: TitleNetworkRequest,
        observation: TitleNetworkObservation,
    ) -> Result<(), Fault> {
        let target = request.context.target;
        if context(machine, target)?.as_ref() != Some(&request.context)
            || !request.ticket.active.load(Ordering::Acquire)
            || !Arc::ptr_eq(&request.binding, &observation.binding)
            || !Arc::ptr_eq(&request.ticket, &observation.ticket)
            || request.call_index != observation.call_index
        {
            return Err(unavailable(target));
        }
        self.validate_title_network_frame(machine, &request.context)?;
        let provider = self
            .launch_network
            .as_mut()
            .ok_or_else(|| unavailable(target))?;
        if provider.baseline_snapshot() != request.baseline {
            return Err(unavailable(target));
        }
        let owner = provider
            .title_owner
            .as_mut()
            .ok_or_else(|| unavailable(target))?;
        if !owner.recognized(provider.module.0)
            || !Arc::ptr_eq(&owner.binding, &request.binding)
            || !owner
                .pending
                .upgrade()
                .is_some_and(|p| Arc::ptr_eq(&p, &request.ticket))
        {
            return Err(unavailable(target));
        }
        let call = self
            .calls
            .get(request.call_index)
            .ok_or_else(|| unavailable(target))?;
        let expected_ordinal = match request.context.operation {
            Operation::Xnet => 80,
            Operation::Wsa => 36,
            Operation::WsaCleanup => 2,
            Operation::XnetCleanup => 52,
            Operation::LastError => 27,
            Operation::Link => 75,
        };
        let expected_arguments: Vec<_> = request
            .context
            .inputs
            .iter()
            .map(|v| Some(*v as u32))
            .collect();
        if call.library != "xam.xex"
            || call.ordinal != expected_ordinal
            || call.target != target
            || call.arguments != expected_arguments
            || call.completed
            || call.result.is_some()
            || !call.outputs.is_empty()
        {
            return Err(unavailable(target));
        }
        let mut negotiated = None;
        let mut highest = None;
        let result = match (request.context.operation, observation.result) {
            (Operation::Xnet | Operation::Wsa, Observed::Startup(result)) => match result {
                Ok(native) => {
                    let information = native.information();
                    if information.version != 0x0202
                        || (
                            information.highest_version & 255,
                            information.highest_version >> 8,
                        ) < (2, 2)
                    {
                        return Err(unavailable(target));
                    }
                    negotiated = Some(information.version);
                    highest = Some(information.highest_version);
                    let managed = Some(Arc::new(ManagedLease::new(native)));
                    if request.context.operation == Operation::Xnet {
                        owner.xnet = managed;
                    } else {
                        owner.wsa = managed;
                    }
                    0
                }
                Err(error) => error
                    .raw_os_error()
                    .filter(|x| *x > 0)
                    .ok_or_else(|| unavailable(target))? as u32,
            },
            (Operation::WsaCleanup | Operation::XnetCleanup, Observed::Cleanup(result)) => {
                match result {
                    Ok(()) => {
                        owner.last_cleanup_error = None;
                        0
                    }
                    Err(error) => {
                        let code = error
                            .raw_os_error()
                            .filter(|x| *x > 0)
                            .ok_or_else(|| unavailable(target))?
                            as u32;
                        owner.last_cleanup_error = Some((request.context.pcr, code));
                        u32::MAX
                    }
                }
            }
            (Operation::LastError, Observed::LastError(code))
                if owner.last_cleanup_error == Some((request.context.pcr, code)) =>
            {
                code
            }
            (Operation::Link, Observed::Link(result)) => {
                let adapter = result.map_err(|_| unavailable(target))?;
                let _observed_up_interface = adapter.interface_luid;
                1
            }
            _ => return Err(unavailable(target)),
        };
        let receipt = TitleNetworkReceipt {
            owner_id: owner.binding.id,
            request_id: request.ticket.id,
            receiver: owner.binding.receiver,
            operation: request.context.operation.name(),
            requested_version: matches!(
                request.context.operation,
                Operation::Xnet | Operation::Wsa
            )
            .then_some(0x0202),
            negotiated_version: negotiated,
            highest_version: highest,
            result,
            retained_native_references: provider.leases.len()
                + owner.snapshot().active_native_leases,
            guest_output_bytes: 0,
            policy: POLICY,
        };
        machine.ctx.gpr[3] = u64::from(result);
        machine.mark_gprs_known(1 << 3);
        let call = &mut self.calls[request.call_index];
        call.outputs
            .push(ServiceOutput::NativeTitleNetwork { receipt });
        call.result = Some(u64::from(result));
        call.completed = true;
        request.ticket.active.store(false, Ordering::Release);
        Ok(())
    }
}
#[cfg(all(test, windows))]
impl NativeLaunchNetwork {
    pub(crate) fn title_reference_fixture(&mut self, active: bool) {
        if active {
            let mut owner = TitleOwner::new(self.module.0, 0x50000).unwrap();
            owner.xnet = Some(Arc::new(ManagedLease::new(
                WinsockLease::startup(0x0202).unwrap(),
            )));
            owner.wsa = Some(Arc::new(ManagedLease::new(
                WinsockLease::startup(0x0202).unwrap(),
            )));
            self.title_owner = Some(owner);
        } else if let Some(owner) = &self.title_owner {
            for lease in [&owner.wsa, &owner.xnet].into_iter().flatten() {
                lease.close().unwrap();
            }
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    const M: u32 = 0x50000;
    const SP: u32 = 0x60100;
    fn fixture() -> (Machine, NativeKernel) {
        let (mut machine, mut kernel) = crate::tests::fixture();
        machine.exclusive_single_thread = true;
        machine.ctx.gpr[13] = 0x6000;
        kernel.virtual_memory =
            crate::virtual_memory::NativeVirtualMemory::for_title(0x82000000, 4096, 0x60000, 4096);
        machine
            .memory
            .map(GuestAddr(0x6100), 0x4000u32.to_be_bytes().to_vec())
            .unwrap();
        machine.memory.map(GuestAddr(0x6150), vec![0; 4]).unwrap();
        machine.memory.map(GuestAddr(0x4073), vec![1]).unwrap();
        kernel.launch_network = Some(NativeLaunchNetwork::lan_policy_fixture());
        for (target, ordinal) in [
            (XNET_STARTUP_EX_TARGET, 80),
            (WSA_STARTUP_EX_TARGET, 36),
            (0x82d08d3c, 2),
            (0x82d08c0c, 52),
            (0x82d08e9c, 27),
            (0x82d08d1c, 75),
        ] {
            kernel.imports.insert(target, ("xam.xex".into(), ordinal));
        }
        machine
            .memory
            .map(GuestAddr(0x60000), vec![0xa5; 4096])
            .unwrap();
        machine.memory.map(GuestAddr(M), vec![0xa5; 416]).unwrap();
        machine.memory.store_u32(GuestAddr(M), 0x822bcf6c).unwrap();
        machine.memory.write(GuestAddr(M + 12), [0], 1).unwrap();
        for (pc, target) in [
            (0x82c8042c, 0x82d08d3cu32),
            (0x82c801dc, 0x82d08c0c),
            (0x82c80680, 0x82d08e9c),
            (0x82c8036c, 0x82d08d1c),
        ] {
            machine
                .memory
                .map(
                    GuestAddr(pc),
                    (0x4800_0000 | target.wrapping_sub(pc) & 0x03ff_fffc)
                        .to_be_bytes()
                        .to_vec(),
                )
                .unwrap();
        }
        for pc in [0x82c801a4, 0x82c80404] {
            machine
                .memory
                .map(GuestAddr(pc), 0x4e800421u32.to_be_bytes().to_vec())
                .unwrap();
        }
        (machine, kernel)
    }
    fn startup(machine: &mut Machine, xnet: bool) -> u32 {
        machine.ctx.gpr[1] = u64::from(SP);
        let frame = if xnet { 112 } else { 128 };
        machine.memory.store_u32(GuestAddr(SP), SP + frame).unwrap();
        machine
            .memory
            .store_u32(GuestAddr(SP + frame), SP + frame + 128)
            .unwrap();
        if xnet {
            machine.last_pc = Some(0x82c801a4);
            machine.ctx.lr = 0x82c801a8;
            machine.ctx.gpr[3..6].copy_from_slice(&[
                1,
                u64::from(SP + 0xc0),
                u64::from(LAUNCH_SDK_REQUEST),
            ]);
            machine
                .memory
                .store_u64(GuestAddr(SP + 0x58), u64::from(M))
                .unwrap();
            machine
                .memory
                .store_u32(GuestAddr(SP + 0x68), 0x8288df90)
                .unwrap();
            machine
                .memory
                .write(GuestAddr(SP + 0xc0), TITLE_CONFIG, 1)
                .unwrap();
            XNET_STARTUP_EX_TARGET
        } else {
            machine.last_pc = Some(0x82c80404);
            machine.ctx.lr = 0x82c80408;
            machine.ctx.gpr[3..7].copy_from_slice(&[
                1,
                0x0202,
                u64::from(M + 16),
                u64::from(LAUNCH_SDK_REQUEST),
            ]);
            machine
                .memory
                .store_u64(GuestAddr(SP + 0x68), u64::from(M))
                .unwrap();
            machine
                .memory
                .store_u32(GuestAddr(SP + 0x78), 0x8288dfa4)
                .unwrap();
            WSA_STARTUP_EX_TARGET
        }
    }
    fn cleanup(machine: &mut Machine, xnet: bool) -> u32 {
        machine.memory.write(GuestAddr(M + 12), [0], 1).unwrap();
        machine.ctx.gpr[1] = u64::from(SP);
        machine.memory.store_u32(GuestAddr(SP), SP + 112).unwrap();
        machine.ctx.gpr[3] = 1;
        machine.ctx.gpr[31] = u64::from(M);
        machine.last_pc = Some(if xnet { 0x82c801dc } else { 0x82c8042c });
        machine.ctx.lr = if xnet { 0x8288e01c } else { 0x8288e004 };
        if xnet { 0x82d08c0c } else { 0x82d08d3c }
    }
    fn complete(machine: &mut Machine, kernel: &mut NativeKernel, target: u32) {
        let request = kernel
            .begin_title_network_startup(machine, target)
            .unwrap()
            .unwrap();
        let observation = request.observe();
        assert!(observation.native_error().is_none());
        kernel
            .complete_title_network_startup(machine, request, observation)
            .unwrap();
        assert_eq!(machine.ctx.gpr[3], 0);
    }
    #[test]
    fn title_v3_real_startup_pair_and_cleanup_preserve_source_output_and_baseline() {
        let (mut machine, mut kernel) = fixture();
        let original = machine.memory.read::<416>(GuestAddr(M), 4).unwrap();
        let baseline = kernel.launch_network.as_ref().unwrap().baseline_snapshot();
        for (xnet, count) in [(true, 5), (false, 6)] {
            let target = startup(&mut machine, xnet);
            complete(&mut machine, &mut kernel, target);
            assert_eq!(
                kernel
                    .launch_network_snapshot()
                    .unwrap()
                    .active_native_leases,
                count
            );
            assert_eq!(
                machine.memory.read::<416>(GuestAddr(M), 4).unwrap(),
                original
            );
            assert_eq!(
                kernel.launch_network.as_ref().unwrap().baseline_snapshot(),
                baseline
            );
        }
        let snapshot = kernel.native_title_network_snapshot().unwrap();
        assert_eq!(snapshot.configuration, TITLE_CONFIG);
        assert_eq!(snapshot.reserved_keys, 4);
        assert_eq!(snapshot.reserved_secure_peers, 32);
        // These are original instructions' writes, not native WSADATA copyout.
        machine
            .memory
            .write(GuestAddr(M + 406), 32767u16.to_be_bytes(), 2)
            .unwrap();
        machine
            .memory
            .write(GuestAddr(M + 408), 32767u16.to_be_bytes(), 2)
            .unwrap();
        machine.memory.write(GuestAddr(M + 12), [1], 1).unwrap();
        let original = machine.memory.read::<400>(GuestAddr(M + 16), 4).unwrap();
        for (xnet, count) in [(false, 5), (true, 4)] {
            let target = cleanup(&mut machine, xnet);
            complete(&mut machine, &mut kernel, target);
            assert_eq!(
                kernel
                    .launch_network_snapshot()
                    .unwrap()
                    .active_native_leases,
                count
            );
            assert_eq!(
                machine.memory.read::<400>(GuestAddr(M + 16), 4).unwrap(),
                original
            );
            assert_eq!(
                kernel.launch_network.as_ref().unwrap().baseline_snapshot(),
                baseline
            );
        }
        assert!(kernel.calls.iter().filter(|c|c.completed).all(|c|matches!(&c.outputs[..],[ServiceOutput::NativeTitleNetwork{receipt}] if receipt.guest_output_bytes==0)));
    }
    #[test]
    fn title_v3_unknown_config_foreign_observation_stale_source_and_host_error_are_atomic() {
        let (mut machine, mut kernel) = fixture();
        let target = startup(&mut machine, true);
        machine.ctx.gpr[13] = 0;
        assert!(
            kernel
                .begin_title_network_startup(&machine, target)
                .is_err()
        );
        machine.ctx.gpr[13] = 0x6000;
        machine.memory.store_u32(GuestAddr(SP), SP + 16).unwrap();
        assert!(
            kernel
                .begin_title_network_startup(&machine, target)
                .is_err()
        );
        startup(&mut machine, true);
        kernel.virtual_memory = Default::default();
        assert!(
            kernel
                .begin_title_network_startup(&machine, target)
                .is_err()
        );
        kernel.virtual_memory =
            crate::virtual_memory::NativeVirtualMemory::for_title(0x82000000, 4096, 0x60000, 4096);
        machine
            .memory
            .write(GuestAddr(SP + 0xc0 + 1), [0], 1)
            .unwrap();
        assert!(
            kernel
                .begin_title_network_startup(&machine, target)
                .is_err()
        );
        assert!(kernel.native_title_network_snapshot().is_none());
        startup(&mut machine, true);
        let request = kernel
            .begin_title_network_startup(&machine, target)
            .unwrap()
            .unwrap();
        let mut observation = request.observe();
        let (_, mut other) = fixture();
        other
            .launch_network
            .as_mut()
            .unwrap()
            .title_reference_fixture(true);
        observation.binding = Arc::clone(
            &other
                .launch_network
                .as_ref()
                .unwrap()
                .title_owner
                .as_ref()
                .unwrap()
                .binding,
        );
        assert!(
            kernel
                .complete_title_network_startup(&mut machine, request, observation)
                .is_err()
        );
        assert_eq!(
            kernel
                .launch_network_snapshot()
                .unwrap()
                .active_native_leases,
            4
        );
        startup(&mut machine, true);
        let request = kernel
            .begin_title_network_startup(&machine, target)
            .unwrap()
            .unwrap();
        let observation = request.observe();
        machine
            .memory
            .write(GuestAddr(SP + 0xc0 + 12), [3], 1)
            .unwrap();
        assert!(
            kernel
                .complete_title_network_startup(&mut machine, request, observation)
                .is_err()
        );
        assert_eq!(
            kernel
                .launch_network_snapshot()
                .unwrap()
                .active_native_leases,
            4
        );
        startup(&mut machine, true);
        let request = kernel
            .begin_title_network_startup(&machine, target)
            .unwrap()
            .unwrap();
        let observation = TitleNetworkObservation {
            binding: Arc::clone(&request.binding),
            ticket: Arc::clone(&request.ticket),
            call_index: request.call_index,
            result: Observed::Startup(Err(io::Error::from_raw_os_error(10091))),
        };
        kernel
            .complete_title_network_startup(&mut machine, request, observation)
            .unwrap();
        assert_eq!(machine.ctx.gpr[3], 10091);
        assert_eq!(
            kernel
                .launch_network_snapshot()
                .unwrap()
                .active_native_leases,
            4
        );
        assert_eq!(
            machine.memory.read::<400>(GuestAddr(M + 16), 4).unwrap(),
            [0xa5; 400]
        );
    }
}
