//! Native-PC LAN-only XNADDR policy at the reached NetConn callback. An actual
//! adapter observation supplies local IPv4/MAC; empty online fields come from
//! the bound RejectAllTransport/no-key namespace, never an invented Live ID.
use crate::{
    LaunchNetworkSnapshot, NativeKernel, NetworkSecurityPolicy, NetworkStartupRoute, ServiceCall,
    ServiceOutput,
};
use native_platform::network_adapter::{ActiveIpv4Adapter, active_ipv4_adapter};
use ppc_runtime::{Fault, GuestAddr, Machine};
use serde::Serialize;
use std::{
    io,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
const TARGET: u32 = 0x82d0_8d0c;
const PC: u32 = 0x82c8_0360;
const RETURN: u32 = 0x82c6_19ac;
const MAX_PENDING: usize = 256;
const POLICY: &str = "Explicit native-PC LAN IPv4 namespace on owned4Winsockreferences/RejectAllTransport/zero securekeys; actual uniqueUP Ethernet/WLAN preferredIPv4/MAC/origin/configuredIPv4gatewayDNS; no Live address, session, connectivity or physicalhardware claim";
static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);
static NEXT_REGISTRY: AtomicU64 = AtomicU64::new(1);
struct Binding {
    registry_id: u64,
    network_module: u32,
}
struct Ticket {
    id: u64,
    active: AtomicBool,
}
pub(super) struct NativeTitleAddress {
    binding: Arc<Binding>,
    pending: Vec<Weak<Ticket>>,
    committed_queries: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NativeTitleAddressSnapshot {
    pub registry_id: u64,
    pub generation: u64,
    pub network_module_identity: u32,
    pub pending_queries: usize,
    pub committed_queries: u64,
    pub policy: &'static str,
}
// Serialize the owned native observation without adding a serde dependency to
// the native OS crate. No pointer or borrowed OS buffer is retained.
#[derive(Serialize)]
#[serde(remote = "ActiveIpv4Adapter")]
struct AdapterObservation {
    adapter_name: String,
    friendly_name: String,
    interface_index: u32,
    interface_luid: u64,
    interface_type: u32,
    adapter_flags: u32,
    ipv4: [u8; 4],
    prefix_length: u8,
    mac: [u8; 6],
    prefix_origin: i32,
    suffix_origin: i32,
    dad_state: i32,
    valid_lifetime: u32,
    preferred_lifetime: u32,
    lease_lifetime: u32,
    ipv4_gateways: Vec<[u8; 4]>,
    ipv4_dns_servers: Vec<[u8; 4]>,
    unrepresented_ipv6_gateway_count: usize,
    unrepresented_ipv6_dns_server_count: usize,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TitleAddressReceipt {
    pub registry_id: u64,
    pub generation: u64,
    pub request_id: u64,
    pub completion_sequence: u64,
    pub caller_thread: u32,
    pub processor_control: u32,
    pub stack_pointer: u32,
    pub netconn: u32,
    pub listener: u32,
    pub output_address: u32,
    pub network_module_identity: u32,
    pub active_native_leases: usize,
    pub registered_secure_keys: usize,
    #[serde(with = "AdapterObservation")]
    pub adapter: ActiveIpv4Adapter,
    pub return_flags: u32,
    pub online_ipv4: [u8; 4],
    pub online_port: u16,
    pub online_identity: [u8; 20],
    pub guest_output_bytes: usize,
    pub policy: &'static str,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Context {
    caller: u32,
    pcr: u32,
    stack: u32,
    netconn: u32,
    listener: u32,
    output: u32,
}
pub struct TitleAddressQuery {
    binding: Arc<Binding>,
    ticket: Arc<Ticket>,
    context: Context,
    capability: LaunchNetworkSnapshot,
    call_index: usize,
}
pub struct TitleAddressObservation {
    binding: Arc<Binding>,
    ticket: Arc<Ticket>,
    call_index: usize,
    result: io::Result<ActiveIpv4Adapter>,
}
impl TitleAddressObservation {
    pub fn native_error(&self) -> Option<&io::Error> {
        self.result.as_ref().err()
    }
}
impl TitleAddressQuery {
    /// Run with process ownership released. GAA receives owned native buffers,
    /// never title memory, and sends no packets or connection requests.
    pub fn observe(&self) -> TitleAddressObservation {
        self.observe_with(active_ipv4_adapter)
    }
    fn observe_with(
        &self,
        observe: impl FnOnce() -> io::Result<ActiveIpv4Adapter>,
    ) -> TitleAddressObservation {
        TitleAddressObservation {
            binding: Arc::clone(&self.binding),
            ticket: Arc::clone(&self.ticket),
            call_index: self.call_index,
            result: if self.ticket.active.load(Ordering::Acquire) {
                observe()
            } else {
                Err(io::Error::other("native LAN query is retired"))
            },
        }
    }
}
impl Drop for TitleAddressQuery {
    fn drop(&mut self) {
        self.ticket.active.store(false, Ordering::Release);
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
fn valid_ipv4(ip: [u8; 4]) -> bool {
    ip[0] != 0 && ip[0] != 127 && ip[0] < 224 && ip[..2] != [169, 254]
}
fn observed_flags(adapter: &ActiveIpv4Adapter) -> Result<u32, Fault> {
    if adapter.adapter_name.is_empty()
        || adapter.adapter_name.contains('\0')
        || adapter.interface_index == 0
        || adapter.interface_luid == 0
        || !matches!(adapter.interface_type, 6 | 71)
        || !valid_ipv4(adapter.ipv4)
        || adapter.prefix_length == 0
        || adapter.prefix_length > 32
        || adapter.mac == [0; 6]
        || adapter.mac[0] & 1 != 0
        || adapter.dad_state != 4
        || adapter.valid_lifetime == 0
        || adapter.preferred_lifetime == 0
        || adapter
            .ipv4_gateways
            .iter()
            .chain(&adapter.ipv4_dns_servers)
            .any(|ip| !valid_ipv4(*ip))
    {
        return Err(unavailable());
    }
    // Windows NL_PREFIX/SUFFIX_ORIGIN: Manual1, DHCP3. DHCP_ENABLED is the
    // actual IP_ADAPTER_ADDRESSES flags bit, not an inferred address property.
    let mut flags = match (adapter.prefix_origin, adapter.suffix_origin) {
        (1, 1) => 4,
        (3, 3) if adapter.adapter_flags & 4 != 0 => 8,
        _ => return Err(unavailable()),
    };
    if !adapter.ipv4_gateways.is_empty() {
        flags |= 0x20
    }
    if !adapter.ipv4_dns_servers.is_empty() {
        flags |= 0x40
    }
    Ok(flags)
}
impl NativeKernel {
    pub fn enable_native_lan_title_address(&mut self) -> io::Result<()> {
        let network = self.launch_network_snapshot().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotConnected,
                "launch network provider is not bound",
            )
        })?;
        if self.title_address.is_some()
            || !self.calls.is_empty()
            || self.thread_runtime.has_children()
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "LAN address namespace requires unused kernel and cannot be replaced",
            ));
        }
        let registry_id = NEXT_REGISTRY
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| io::Error::other("LAN address registry exhausted"))?;
        self.title_address = Some(NativeTitleAddress {
            binding: Arc::new(Binding {
                registry_id,
                network_module: network.module_identity,
            }),
            pending: Vec::new(),
            committed_queries: 0,
        });
        Ok(())
    }
    pub fn native_title_address_snapshot(&self) -> Option<NativeTitleAddressSnapshot> {
        self.title_address
            .as_ref()
            .map(|provider| NativeTitleAddressSnapshot {
                registry_id: provider.binding.registry_id,
                generation: 1,
                network_module_identity: provider.binding.network_module,
                pending_queries: provider
                    .pending
                    .iter()
                    .filter(|ticket| {
                        ticket
                            .upgrade()
                            .is_some_and(|ticket| ticket.active.load(Ordering::Acquire))
                    })
                    .count(),
                committed_queries: provider.committed_queries,
                policy: POLICY,
            })
    }
    fn title_address_capability(&self) -> Result<LaunchNetworkSnapshot, Fault> {
        let snapshot = self
            .launch_network
            .as_ref()
            .and_then(|p| p.baseline_capability_snapshot())
            .ok_or_else(unavailable)?;
        if snapshot.security != NetworkSecurityPolicy::RejectAllTransport
            || snapshot.registered_keys != 0
            || snapshot.retained_config != Some([13, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0])
            || snapshot.active_native_leases != 4
            || snapshot.native_startup_references.len() != 4
            || snapshot.successful_xnet_startups != 2
            || snapshot.successful_wsa_startups != 2
            || snapshot.successful_wsa22_startups != 1
            || snapshot.successful_wsa20_startups != 1
            || snapshot
                .native_startup_references
                .iter()
                .filter(|r| r.route == NetworkStartupRoute::XnetStartup)
                .count()
                != 2
            || snapshot
                .native_startup_references
                .iter()
                .any(|r| r.negotiated_version != r.requested_version)
        {
            return Err(unavailable());
        }
        Ok(snapshot)
    }
    fn title_address_context(&self, machine: &Machine) -> Result<Context, Fault> {
        if !self
            .imports
            .get(&TARGET)
            .is_some_and(|(library, ordinal)| library == "xam.xex" && *ordinal == 73)
        {
            return Err(unavailable());
        }
        machine.require_known_gprs((1 << 1) | (0b11 << 3) | (1 << 13) | (1 << 31))?;
        if !machine.exclusive_single_thread
            || machine.last_pc != Some(PC)
            || (machine.ctx.lr != u64::from(RETURN)
                && machine.ctx.lr != RETURN as i32 as i64 as u64)
            || word(machine, 3)? != 1
        {
            return Err(unavailable());
        }
        for (pc, expected) in [
            (PC, 0x4808_89ac),
            (0x82c8_0358, 0x7c64_1b78),
            (0x82c8_035c, 0x3860_0001),
            (0x82c6_19a8, 0x4801_e9b1),
            (RETURN, 0x907f_02ac),
        ] {
            if machine.memory.load_u32(GuestAddr(pc))? != expected {
                return Err(unavailable());
            }
        }
        let caller = self.thread_objects.validate_current(machine, TARGET)?;
        let stack = word(machine, 1)?;
        self.validate_owned_title_frame(machine, caller, stack, 224, TARGET)?;
        let netconn = word(machine, 31)?;
        if netconn == 0
            || !netconn.is_multiple_of(4)
            || machine.memory.load_u32(GuestAddr(0x82d9_022c))? != netconn
        {
            return Err(unavailable());
        }
        let output = word(machine, 4)?;
        if netconn.checked_add(620) != Some(output) {
            return Err(unavailable());
        }
        machine.memory.validate_range(GuestAddr(output), 36, 4)?;
        let listener = machine
            .memory
            .load_u32(GuestAddr(netconn.checked_add(612).ok_or_else(unavailable)?))?;
        if !self.native_notifications_snapshot().is_some_and(|hub| {
            hub.listeners
                .iter()
                .any(|l| l.handle == listener && l.mask == 0xef && l.maximum_version == 3)
        }) {
            return Err(unavailable());
        }
        Ok(Context {
            caller,
            pcr: word(machine, 13)?,
            stack,
            netconn,
            listener,
            output,
        })
    }
    pub fn begin_title_address_query(
        &mut self,
        machine: &Machine,
        target: u32,
    ) -> Result<Option<TitleAddressQuery>, Fault> {
        let Some((library, ordinal)) = self.imports.get(&target) else {
            return Ok(None);
        };
        if library != "xam.xex" || *ordinal != 73 {
            return Ok(None);
        }
        if target != TARGET {
            return Err(Fault::ServiceUnavailable { target });
        }
        let context = self.title_address_context(machine)?;
        let capability = self.title_address_capability()?;
        let provider = self.title_address.as_mut().ok_or_else(unavailable)?;
        if provider.binding.network_module != capability.module_identity {
            return Err(unavailable());
        }
        provider.pending.retain(|ticket| {
            ticket
                .upgrade()
                .is_some_and(|ticket| ticket.active.load(Ordering::Acquire))
        });
        if provider.pending.len() >= MAX_PENDING {
            return Err(unavailable());
        }
        provider.pending.try_reserve(1).map_err(|_| unavailable())?;
        self.calls.try_reserve(1).map_err(|_| unavailable())?;
        let mut arguments = Vec::new();
        arguments.try_reserve_exact(2).map_err(|_| unavailable())?;
        arguments.extend([Some(1), Some(context.output)]);
        let mut outputs = Vec::new();
        outputs.try_reserve_exact(1).map_err(|_| unavailable())?;
        let id = NEXT_REQUEST
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| unavailable())?;
        let ticket = Arc::new(Ticket {
            id,
            active: AtomicBool::new(true),
        });
        provider.pending.push(Arc::downgrade(&ticket));
        let request = TitleAddressQuery {
            binding: Arc::clone(&provider.binding),
            ticket,
            context,
            capability,
            call_index: self.calls.len(),
        };
        self.calls.push(ServiceCall {
            library: "xam.xex".into(),
            ordinal: 73,
            target,
            arguments,
            result: None,
            completed: false,
            outputs,
        });
        Ok(Some(request))
    }
    pub fn complete_title_address_query(
        &mut self,
        machine: &mut Machine,
        request: TitleAddressQuery,
        observation: TitleAddressObservation,
    ) -> Result<(), Fault> {
        let capability = self.title_address_capability()?;
        let provider = self.title_address.as_ref().ok_or_else(unavailable)?;
        if !Arc::ptr_eq(&provider.binding, &request.binding)
            || !Arc::ptr_eq(&request.binding, &observation.binding)
            || !Arc::ptr_eq(&request.ticket, &observation.ticket)
            || request.call_index != observation.call_index
            || !request.ticket.active.load(Ordering::Acquire)
            || !provider.pending.iter().any(|ticket| {
                ticket
                    .upgrade()
                    .is_some_and(|ticket| Arc::ptr_eq(&ticket, &request.ticket))
            })
            || capability != request.capability
            || self.title_address_context(machine)? != request.context
        {
            return Err(unavailable());
        }
        let call = self.calls.get(request.call_index).ok_or_else(unavailable)?;
        if call.library != "xam.xex"
            || call.ordinal != 73
            || call.target != TARGET
            || call.arguments != [Some(1), Some(request.context.output)]
            || call.completed
            || call.result.is_some()
            || !call.outputs.is_empty()
        {
            return Err(unavailable());
        }
        let adapter = observation.result.map_err(|_| unavailable())?;
        let flags = observed_flags(&adapter)?;
        let sequence = provider
            .committed_queries
            .checked_add(1)
            .ok_or_else(unavailable)?;
        let mut output = [0; 36];
        output[..4].copy_from_slice(&adapter.ipv4);
        output[10..16].copy_from_slice(&adapter.mac);
        let receipt = TitleAddressReceipt {
            registry_id: provider.binding.registry_id,
            generation: 1,
            request_id: request.ticket.id,
            completion_sequence: sequence,
            caller_thread: request.context.caller,
            processor_control: request.context.pcr,
            stack_pointer: request.context.stack,
            netconn: request.context.netconn,
            listener: request.context.listener,
            output_address: request.context.output,
            network_module_identity: capability.module_identity,
            active_native_leases: self
                .launch_network_snapshot()
                .ok_or_else(unavailable)?
                .active_native_leases,
            registered_secure_keys: capability.registered_keys,
            adapter,
            return_flags: flags,
            online_ipv4: [0; 4],
            online_port: 0,
            online_identity: [0; 20],
            guest_output_bytes: 36,
            policy: POLICY,
        };
        self.calls[request.call_index]
            .outputs
            .try_reserve(1)
            .map_err(|_| unavailable())?;
        machine
            .memory
            .write(GuestAddr(request.context.output), output, 4)?;
        machine.ctx.gpr[3] = u64::from(flags);
        machine.mark_gprs_known(1 << 3);
        self.title_address
            .as_mut()
            .expect("provider checked")
            .committed_queries = sequence;
        let call = &mut self.calls[request.call_index];
        call.outputs
            .push(ServiceOutput::NativeTitleAddress { receipt });
        call.result = Some(u64::from(flags));
        call.completed = true;
        Ok(())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use ppc_runtime::Services;
    const STACK: u32 = 0x10000;
    const SP: u32 = STACK + 256;
    const N: u32 = 0x20000;
    pub(super) fn fixture() -> (Machine, NativeKernel) {
        let (mut m, mut k) = crate::tests::fixture();
        k.launch_network = Some(crate::network::NativeLaunchNetwork::lan_policy_fixture());
        k.enable_native_lan_title_address().unwrap();
        k.enable_native_storage_notifications().unwrap();
        k.virtual_memory =
            crate::virtual_memory::NativeVirtualMemory::for_title(0x82000000, 4096, STACK, 4096);
        k.imports.insert(TARGET, ("xam.xex".into(), 73));
        k.imports.insert(0x82d0_81fc, ("xam.xex".into(), 650));
        m.memory
            .map_regions_atomic(vec![
                (GuestAddr(STACK), vec![0xa5; 4096]),
                (GuestAddr(N), vec![0x5a; 800]),
                (GuestAddr(0x82d9_022c), N.to_be_bytes().to_vec()),
                (GuestAddr(0x6100), 0x4000u32.to_be_bytes().to_vec()),
                (GuestAddr(0x6150), vec![0; 4]),
                (GuestAddr(0x4073), vec![1]),
            ])
            .unwrap();
        for (pc, value) in [
            (PC, 0x4808_89acu32),
            (0x82c8_0358, 0x7c64_1b78),
            (0x82c8_035c, 0x3860_0001),
            (0x82c6_19a8, 0x4801_e9b1),
            (RETURN, 0x907f_02ac),
            (0x82c7_0104, 0x4809_80f8),
        ] {
            m.memory
                .map(GuestAddr(pc), value.to_be_bytes().to_vec())
                .unwrap();
        }
        m.exclusive_single_thread = true;
        m.ctx.gpr[1] = u64::from(SP);
        m.ctx.gpr[13] = 0x6000;
        m.last_pc = Some(0x82c7_0104);
        m.ctx.lr = 0x82c6_2014;
        m.ctx.gpr[3] = 0xef;
        m.ctx.gpr[4] = 3;
        k.call(&mut m, 0x82d0_81fc).unwrap();
        let listener = m.ctx.gpr[3] as u32;
        m.memory.store_u32(GuestAddr(N + 612), listener).unwrap();
        reset(&mut m);
        (m, k)
    }
    fn reset(m: &mut Machine) {
        m.last_pc = Some(PC);
        m.ctx.lr = u64::from(RETURN);
        m.ctx.gpr[3] = 1;
        m.ctx.gpr[4] = u64::from(N + 620);
        m.ctx.gpr[31] = u64::from(N);
        m.mark_gprs_known((0b11 << 3) | (1 << 31));
        m.memory.store_u32(GuestAddr(SP), SP + 224).unwrap();
    }
    fn sample() -> ActiveIpv4Adapter {
        ActiveIpv4Adapter {
            adapter_name: "synthetic-lan-policy".into(),
            friendly_name: "synthetic".into(),
            interface_index: 12,
            interface_luid: 123,
            interface_type: 6,
            adapter_flags: 4,
            ipv4: [192, 0, 2, 10],
            prefix_length: 24,
            mac: [2, 3, 4, 5, 6, 7],
            prefix_origin: 3,
            suffix_origin: 3,
            dad_state: 4,
            valid_lifetime: 60,
            preferred_lifetime: 60,
            lease_lifetime: 120,
            ipv4_gateways: vec![[192, 0, 2, 1]],
            ipv4_dns_servers: vec![],
            unrepresented_ipv6_gateway_count: 0,
            unrepresented_ipv6_dns_server_count: 0,
        }
    }
    fn bytes(m: &Machine) -> Vec<(u32, Vec<u8>)> {
        m.memory.regions().map(|(a, b)| (a.0, b.to_vec())).collect()
    }
    #[test]
    fn lan_copyout_is_exact_and_parallel_tickets_commit_in_completion_order() {
        let (mut m, mut k) = fixture();
        let first = k.begin_title_address_query(&m, TARGET).unwrap().unwrap();
        let second = k.begin_title_address_query(&m, TARGET).unwrap().unwrap();
        assert_eq!(
            k.native_title_address_snapshot().unwrap().pending_queries,
            2
        );
        let first_observation = first.observe_with(|| Ok(sample()));
        let mut other = sample();
        other.ipv4 = [192, 0, 2, 11];
        other.prefix_origin = 1;
        other.suffix_origin = 1;
        other.ipv4_dns_servers.push([192, 0, 2, 53]);
        let second_observation = second.observe_with(|| Ok(other));
        let before = m.memory.read::<88>(GuestAddr(N + 608), 4).unwrap();
        k.complete_title_address_query(&mut m, second, second_observation)
            .unwrap();
        assert_eq!(m.ctx.gpr[3], 0x64);
        reset(&mut m);
        k.complete_title_address_query(&mut m, first, first_observation)
            .unwrap();
        assert_eq!(m.ctx.gpr[3], 0x28);
        let after = m.memory.read::<88>(GuestAddr(N + 608), 4).unwrap();
        assert_eq!(&after[..12], &before[..12]);
        assert_eq!(&after[48..], &before[48..]);
        let output = m.memory.read::<36>(GuestAddr(N + 620), 4).unwrap();
        assert_eq!(&output[..4], &sample().ipv4);
        assert_eq!(&output[4..10], &[0; 6]);
        assert_eq!(&output[10..16], &sample().mac);
        assert_eq!(&output[16..], &[0; 20]);
        let calls: Vec<_> = k.calls.iter().filter(|call| call.ordinal == 73).collect();
        assert_eq!(calls.len(), 2);
        for (call, sequence) in calls.into_iter().zip([2, 1]) {
            assert_eq!(call.arguments, [Some(1), Some(N + 620)]);
            assert!(call.completed);
            let [ServiceOutput::NativeTitleAddress { receipt }] = call.outputs.as_slice() else {
                panic!("receipt")
            };
            assert_eq!(receipt.completion_sequence, sequence);
            assert_eq!(receipt.guest_output_bytes, 36);
            assert_eq!(receipt.return_flags & 0x82, 0);
        }
        let state = k.native_title_address_snapshot().unwrap();
        assert_eq!(state.committed_queries, 2);
        assert_eq!(state.pending_queries, 0);
    }
    #[test]
    fn errors_foreign_provider_and_changed_context_retire_without_writes() {
        for case in 0..7 {
            let (mut m, mut k) = fixture();
            let request = k.begin_title_address_query(&m, TARGET).unwrap().unwrap();
            let mut observation = request.observe_with(|| {
                if case == 0 {
                    Err(io::Error::other("synthetic native failure"))
                } else {
                    Ok(sample())
                }
            });
            match case {
                1 => m.ctx.lr += 4,
                2 => m.ctx.gpr[4] += 4,
                3 => m.memory.store_u32(GuestAddr(0x82d9_022c), N + 4).unwrap(),
                4 => {
                    let (_, other) = fixture();
                    observation.binding =
                        Arc::clone(&other.title_address.as_ref().unwrap().binding);
                }
                5 => k.launch_network = None,
                6 => m.memory.unmap_exact(GuestAddr(N), 800).unwrap(),
                _ => {}
            }
            let before = bytes(&m);
            let registers = m.ctx.gpr;
            assert!(
                k.complete_title_address_query(&mut m, request, observation)
                    .is_err()
            );
            assert_eq!(bytes(&m), before);
            assert_eq!(m.ctx.gpr, registers);
            assert!(!k.calls.last().unwrap().completed);
            assert!(k.calls.last().unwrap().outputs.is_empty());
            assert_eq!(
                k.native_title_address_snapshot().unwrap().pending_queries,
                0
            );
            assert_eq!(
                k.native_title_address_snapshot().unwrap().committed_queries,
                0
            );
        }
        let (m, mut k) = fixture();
        let request = k.begin_title_address_query(&m, TARGET).unwrap().unwrap();
        drop(request);
        assert_eq!(
            k.native_title_address_snapshot().unwrap().pending_queries,
            0
        );
        k.title_address = None;
        assert!(k.begin_title_address_query(&m, TARGET).is_err());
    }
    #[test]
    fn netconn_vacant_user_polls_preserve_memory_without_unused_register_inputs() {
        let (mut m, mut k) = fixture();
        k.enable_native_title_users().unwrap();
        k.imports.insert(0x82d0_807c, ("xam.xex".into(), 528));
        for (pc, value) in [
            (0x823c_eb40, 0x4893_953cu32),
            (0x82c6_17e4, 0x4b76_d35d),
            (0x82c6_1588, 0x4b76_d5b9),
            (0x82c6_1504, 0x4b76_d63d),
        ] {
            m.memory
                .map(GuestAddr(pc), value.to_be_bytes().to_vec())
                .unwrap();
        }
        for (lr, frame) in [(0x82c6_17e8, 224), (0x82c6_158c, 112), (0x82c6_1508, 112)] {
            for index in 0..4 {
                m.last_pc = Some(0x823c_eb40);
                m.ctx.lr = lr;
                m.ctx.gpr[3] = index;
                m.mark_gprs_known(1 << 3);
                m.memory.store_u32(GuestAddr(SP), SP + frame).unwrap();
                for r in (4..13).chain(29..32) {
                    m.invalidate_gpr(r, 0x1234);
                }
                let before = bytes(&m);
                k.call(&mut m, 0x82d0_807c).unwrap();
                assert_eq!(m.ctx.gpr[3], 0);
                assert_eq!(bytes(&m), before);
                assert_eq!(k.calls.last().unwrap().arguments, [Some(index as u32)]);
            }
        }
        let queries = k.native_title_users_snapshot().unwrap().successful_queries;
        assert_eq!(queries, 12);
        m.ctx.gpr[3] = 4;
        assert!(k.call(&mut m, 0x82d0_807c).is_err());
        assert_eq!(
            k.native_title_users_snapshot().unwrap().successful_queries,
            queries
        );
        m.ctx.gpr[3] = 0;
        k.title_users = None;
        assert!(k.call(&mut m, 0x82d0_807c).is_err());
    }
    #[test]
    fn lan_pending_queries_survive_recognized_title_reference_addition_and_removal() {
        let (mut machine, mut kernel) = fixture();
        let request = kernel
            .begin_title_address_query(&machine, TARGET)
            .unwrap()
            .unwrap();
        let observation = request.observe_with(|| Ok(sample()));
        kernel
            .launch_network
            .as_mut()
            .unwrap()
            .title_reference_fixture(true);
        kernel
            .complete_title_address_query(&mut machine, request, observation)
            .unwrap();
        let ServiceOutput::NativeTitleAddress { receipt } =
            &kernel.calls.last().unwrap().outputs[0]
        else {
            panic!("wrong receipt")
        };
        assert_eq!(receipt.active_native_leases, 6);
        reset(&mut machine);
        let request = kernel
            .begin_title_address_query(&machine, TARGET)
            .unwrap()
            .unwrap();
        let observation = request.observe_with(|| Ok(sample()));
        kernel
            .launch_network
            .as_mut()
            .unwrap()
            .title_reference_fixture(false);
        kernel
            .complete_title_address_query(&mut machine, request, observation)
            .unwrap();
        let ServiceOutput::NativeTitleAddress { receipt } =
            &kernel.calls.last().unwrap().outputs[0]
        else {
            panic!("wrong receipt")
        };
        assert_eq!(receipt.active_native_leases, 4);
    }
}
