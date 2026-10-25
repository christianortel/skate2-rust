//! Explicit, bounded native launch ABI profile for the original Skate 2 callers.
//!
//! 201A3D00 is the original title's minimum XAM ABI target, declared by this
//! adapter. It is NOT an observed Xbox/Windows version or a connectivity claim.
//! Only owned module lookup, exports80/36, and their verified callers exist.
//! XNet's reached13B configuration reserves four empty keys and rejects all
//! transport. No secure wire protocol, socket, notification or event wait is
//! fabricated. Actual WSAStartup leases back successful startup calls.
//!
//! Original caller/output evidence: raw image SHA256
//! de86d0d44ba52271f884d8c17557332757f3589431e7b9c330dd7bfd9c1f8e11;
//! 82C80110/82C80370,82620198,82C60FB8,82C65028. The frontend must bind
//! that original image. Only the observed BE16 version word of the400B WSA
//! buffer is supported; its host-pointer fields are never serialized.

use native_platform::network::{WinsockInformation, WinsockLease};
use ppc_runtime::{Fault, GuestAddr, Machine};
use serde::Serialize;
use std::{
    io,
    sync::atomic::{AtomicU32, Ordering},
};

/// Guest dispatch identities, not addresses of host functions or guest RAM.
/// The AOT frontend must explicitly register these two external call targets.
pub const XNET_STARTUP_EX_TARGET: u32 = 0x7f10_0050;
pub const WSA_STARTUP_EX_TARGET: u32 = 0x7f10_0024;
pub const LAUNCH_ABI_TARGET: u32 = 0x201a_3d00;
pub const LAUNCH_SDK_REQUEST: u32 = 0x201d_dd00;
const CONFIG: [u8; 13] = [13, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0];
const MAX_LEASES: usize = 3;
static NEXT_PROVIDER: AtomicU32 = AtomicU32::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum NetworkAbiProfile {
    /// Declared port policy; no measured console/Windows version is implied.
    Skate2WindowsLaunchV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum NetworkSecurityPolicy {
    /// Empty reserved keys are real owned state. Secure and plaintext traffic
    /// both remain unavailable until an actual transport is implemented.
    RejectAllTransport,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LaunchNetworkSnapshot {
    pub profile: NetworkAbiProfile,
    pub declared_abi_target: u32,
    pub sdk_request: u32,
    pub module_identity: u32,
    pub implemented_export_ordinals: [u16; 2],
    pub security: NetworkSecurityPolicy,
    pub key_capacity: usize,
    pub registered_keys: usize,
    pub retained_config: Option<[u8; 13]>,
    pub successful_xnet_startups: u32,
    pub successful_wsa_startups: u32,
    pub active_native_leases: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "operation")]
pub enum LaunchNetworkReceipt {
    DeclaredProfile {
        profile: NetworkAbiProfile,
        declared_abi_target: u32,
        /// A fixed description of this software policy, not a host query.
        source: &'static str,
    },
    Module {
        module_identity: u32,
        output_address: u32,
    },
    Procedure {
        module_identity: u32,
        ordinal: u32,
        guest_dispatch_identity: u32,
        output_address: u32,
    },
    Startup {
        xnet: bool,
        native_version: u16,
        native_highest_version: u16,
        active_native_leases: usize,
        output_address: Option<u32>,
        /// Only the observed negotiated version word, in console byte order.
        output_version_bytes: Option<[u8; 2]>,
    },
    NativeStartupFailed {
        xnet: bool,
        native_error: i32,
    },
}

#[derive(Debug)]
struct ModuleIdentity(u32);

pub(super) struct NativeLaunchNetwork {
    module: ModuleIdentity,
    reserved_key_slots: [Option<[u8; 16]>; 4],
    config: Option<[u8; 13]>,
    leases: Vec<WinsockLease>,
    xnet_startups: u32,
    wsa_startups: u32,
}

fn unavailable(target: u32) -> Fault {
    Fault::ServiceUnavailable { target }
}

fn guest_word(machine: &Machine, register: usize, target: u32) -> Result<u32, Fault> {
    machine.require_known_gprs(1 << register)?;
    let raw = machine.ctx.gpr[register];
    let value = raw as u32;
    if raw != u64::from(value) && raw != value as i32 as i64 as u64 {
        return Err(unavailable(target));
    }
    Ok(value)
}

fn stack_output(machine: &Machine, offset: u32, target: u32) -> Result<u32, Fault> {
    guest_word(machine, 1, target)?
        .checked_add(offset)
        .ok_or_else(|| unavailable(target))
}

fn caller(machine: &Machine, target: u32, allowed: &[(u32, u32)]) -> Result<(), Fault> {
    if !machine.exclusive_single_thread {
        return Err(unavailable(target));
    }
    let pc = machine.last_pc.ok_or_else(|| unavailable(target))?;
    let expected = allowed
        .iter()
        .find(|x| x.0 == pc)
        .ok_or_else(|| unavailable(target))?
        .1;
    if machine.memory.load_u32(GuestAddr(pc))? != expected {
        return Err(unavailable(target));
    }
    Ok(())
}

impl NativeLaunchNetwork {
    pub(super) fn bind() -> io::Result<Self> {
        if !cfg!(windows) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Windows launch profile only",
            ));
        }
        let sequence = NEXT_PROVIDER
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < 0x000f_ffff).then(|| n + 1)
            })
            .map_err(|_| io::Error::other("native network provider identity exhausted"))?;
        let mut leases = Vec::new();
        leases
            .try_reserve_exact(MAX_LEASES)
            .map_err(io::Error::other)?;
        Ok(Self {
            module: ModuleIdentity(0x7f20_0000 | sequence),
            reserved_key_slots: [None; 4],
            config: None,
            leases,
            xnet_startups: 0,
            wsa_startups: 0,
        })
    }

    pub(super) fn snapshot(&self) -> LaunchNetworkSnapshot {
        LaunchNetworkSnapshot {
            profile: NetworkAbiProfile::Skate2WindowsLaunchV1,
            declared_abi_target: LAUNCH_ABI_TARGET,
            sdk_request: LAUNCH_SDK_REQUEST,
            module_identity: self.module.0,
            implemented_export_ordinals: [80, 36],
            security: NetworkSecurityPolicy::RejectAllTransport,
            key_capacity: self.reserved_key_slots.len(),
            registered_keys: self
                .reserved_key_slots
                .iter()
                .filter(|k| k.is_some())
                .count(),
            retained_config: self.config,
            successful_xnet_startups: self.xnet_startups,
            successful_wsa_startups: self.wsa_startups,
            active_native_leases: self.leases.len(),
        }
    }

    pub(super) fn service(
        &mut self,
        machine: &mut Machine,
        ordinal: u16,
        target: u32,
    ) -> Result<(u32, LaunchNetworkReceipt), Fault> {
        self.service_with_startup(machine, ordinal, target, || WinsockLease::startup(0x0202))
    }

    fn service_with_startup(
        &mut self,
        machine: &mut Machine,
        ordinal: u16,
        target: u32,
        startup: impl FnOnce() -> io::Result<WinsockLease>,
    ) -> Result<(u32, LaunchNetworkReceipt), Fault> {
        let expected_target = match ordinal {
            642 => 0x82d0_812c,
            405 => 0x82d0_909c,
            407 => 0x82d0_8abc,
            80 => XNET_STARTUP_EX_TARGET,
            36 => WSA_STARTUP_EX_TARGET,
            _ => return Err(unavailable(target)),
        };
        if target != expected_target {
            return Err(unavailable(target));
        }
        match ordinal {
            642 => {
                caller(
                    machine,
                    target,
                    &[(0x82c8_0134, 0x4808_7ff9), (0x82c8_0390, 0x4808_7d9d)],
                )?;
                Ok((
                    LAUNCH_ABI_TARGET,
                    LaunchNetworkReceipt::DeclaredProfile {
                        profile: NetworkAbiProfile::Skate2WindowsLaunchV1,
                        declared_abi_target: LAUNCH_ABI_TARGET,
                        source: "declared Rust adapter ABI target from original title minimum; not an observed system version",
                    },
                ))
            }
            405 => {
                caller(
                    machine,
                    target,
                    &[(0x82c8_0154, 0x4808_8f49), (0x82c8_03b0, 0x4808_8ced)],
                )?;
                let name = guest_word(machine, 3, target)?;
                let output = guest_word(machine, 4, target)?;
                if name != 0x8202_54fc
                    || output != stack_output(machine, 0x54, target)?
                    || machine.memory.read::<8>(GuestAddr(name), 1)? != *b"xam.xex\0"
                {
                    return Err(unavailable(target));
                }
                machine.memory.validate_range(GuestAddr(output), 4, 4)?;
                machine.memory.store_u32(GuestAddr(output), self.module.0)?;
                Ok((
                    0,
                    LaunchNetworkReceipt::Module {
                        module_identity: self.module.0,
                        output_address: output,
                    },
                ))
            }
            407 => {
                caller(
                    machine,
                    target,
                    &[(0x82c8_016c, 0x4808_8951), (0x82c8_03c8, 0x4808_86f5)],
                )?;
                let module = guest_word(machine, 3, target)?;
                let selector = guest_word(machine, 4, target)?;
                let output = guest_word(machine, 5, target)?;
                let expected_selector = if machine.last_pc == Some(0x82c8_016c) {
                    80
                } else {
                    36
                };
                if selector != expected_selector {
                    return Err(unavailable(target));
                }
                let dispatch = match selector {
                    80 => XNET_STARTUP_EX_TARGET,
                    36 => WSA_STARTUP_EX_TARGET,
                    _ => return Err(unavailable(target)),
                };
                if module != self.module.0
                    || output != stack_output(machine, 0x50, target)?
                    || machine.memory.load_u32(GuestAddr(output))? != 0
                {
                    return Err(unavailable(target));
                }
                machine.memory.store_u32(GuestAddr(output), dispatch)?;
                Ok((
                    0,
                    LaunchNetworkReceipt::Procedure {
                        module_identity: module,
                        ordinal: selector,
                        guest_dispatch_identity: dispatch,
                        output_address: output,
                    },
                ))
            }
            80 | 36 => {
                let xnet = ordinal == 80;
                let (pc, word) = if xnet {
                    (0x82c8_01a4, 0x4e80_0421)
                } else {
                    (0x82c8_0404, 0x4e80_0421)
                };
                caller(machine, target, &[(pc, word)])?;
                let expected_target = if xnet {
                    XNET_STARTUP_EX_TARGET
                } else {
                    WSA_STARTUP_EX_TARGET
                };
                if target != expected_target || guest_word(machine, 3, target)? != 1 {
                    return Err(unavailable(target));
                }
                let output = if xnet {
                    let config = guest_word(machine, 4, target)?;
                    if config != stack_output(machine, 0xc0, target)?
                        || machine.memory.read::<13>(GuestAddr(config), 1)? != CONFIG
                        || guest_word(machine, 5, target)? != LAUNCH_SDK_REQUEST
                        || self.xnet_startups >= 2
                        || self.wsa_startups != 0
                    {
                        return Err(unavailable(target));
                    }
                    None
                } else {
                    let output = guest_word(machine, 5, target)?;
                    if guest_word(machine, 4, target)? != 0x0202
                        || guest_word(machine, 6, target)? != LAUNCH_SDK_REQUEST
                        || output != stack_output(machine, 0xe0, target)?
                        || self.xnet_startups == 0
                        || self.wsa_startups != 0
                        || machine.memory.read::<400>(GuestAddr(output), 4)? != [0; 400]
                    {
                        return Err(unavailable(target));
                    }
                    Some(output)
                };
                if self.leases.len() >= MAX_LEASES {
                    return Err(unavailable(target));
                }
                // All input/output/capacity validation precedes the host call.
                // Successful references fit pre-reserved storage; a failure
                // changes no title memory, config, keys, or startup counters.
                let lease = match startup() {
                    Ok(lease) => lease,
                    Err(error) => {
                        let code = error
                            .raw_os_error()
                            .filter(|code| *code > 0)
                            .ok_or_else(|| unavailable(target))?;
                        return Ok((
                            code as u32,
                            LaunchNetworkReceipt::NativeStartupFailed {
                                xnet,
                                native_error: code,
                            },
                        ));
                    }
                };
                let WinsockInformation {
                    version,
                    highest_version,
                } = lease.information();
                if version != 0x0202 || highest_version < 0x0202 {
                    // A genuine but unsupported negotiation is balanced by
                    // the uncommitted lease's Drop; no version is invented.
                    return Err(unavailable(target));
                }
                // Only offset0's BE16 word is consumed by the original400B
                // caller. No other console field is inferred from WSADATA.
                let bytes = output.map(|_| version.to_be_bytes());
                if let Some(address) = output {
                    machine
                        .memory
                        .write(GuestAddr(address), bytes.expect("output bytes"), 2)?;
                }
                self.leases.push(lease);
                if xnet {
                    self.config = Some(CONFIG);
                    self.xnet_startups += 1;
                } else {
                    self.wsa_startups += 1;
                }
                Ok((
                    0,
                    LaunchNetworkReceipt::Startup {
                        xnet,
                        native_version: version,
                        native_highest_version: highest_version,
                        active_native_leases: self.leases.len(),
                        output_address: output,
                        output_version_bytes: bytes,
                    },
                ))
            }
            _ => Err(unavailable(target)),
        }
    }
}

impl super::NativeKernel {
    /// Opt into the implemented named native ABI policy. This is not a query
    /// of Windows/console version and does not claim network connectivity.
    /// The shared title kernel must outlive its original native children.
    pub fn enable_skate2_launch_network_profile(&mut self) -> io::Result<()> {
        if self.launch_network.is_some()
            || self.imports.contains_key(&XNET_STARTUP_EX_TARGET)
            || self.imports.contains_key(&WSA_STARTUP_EX_TARGET)
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "launch network profile already bound or target collision",
            ));
        }
        let provider = NativeLaunchNetwork::bind()?;
        self.imports
            .insert(XNET_STARTUP_EX_TARGET, ("xam.xex".into(), 80));
        self.imports
            .insert(WSA_STARTUP_EX_TARGET, ("xam.xex".into(), 36));
        self.launch_network = Some(provider);
        Ok(())
    }

    pub fn launch_network_snapshot(&self) -> Option<LaunchNetworkSnapshot> {
        self.launch_network
            .as_ref()
            .map(NativeLaunchNetwork::snapshot)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn fixture() -> (Machine, NativeLaunchNetwork) {
        let mut m = Machine::default();
        m.exclusive_single_thread = true;
        m.memory.map(GuestAddr(0x1000), vec![0; 1024]).unwrap();
        m.memory.write(GuestAddr(0x1000), CONFIG, 1).unwrap();
        m.memory
            .map(GuestAddr(0x8202_54fc), b"xam.xex\0".to_vec())
            .unwrap();
        for (pc, word) in [
            (0x82c8_0134, 0x4808_7ff9_u32),
            (0x82c8_0154, 0x4808_8f49),
            (0x82c8_016c, 0x4808_8951),
            (0x82c8_01a4, 0x4e80_0421),
            (0x82c8_0404, 0x4e80_0421),
        ] {
            m.memory
                .map(GuestAddr(pc), word.to_be_bytes().to_vec())
                .unwrap();
        }
        (m, NativeLaunchNetwork::bind().unwrap())
    }

    fn xnet(m: &mut Machine) {
        m.last_pc = Some(0x82c8_01a4);
        m.ctx.gpr[1] = 0x0f40;
        m.ctx.gpr[3..6].copy_from_slice(&[1, 0x1000, u64::from(LAUNCH_SDK_REQUEST)]);
    }

    #[test]
    fn native_repeated_startup_and_observed_version_output_have_owned_state() {
        let (mut m, mut network) = fixture();
        for expected in 1..=2 {
            xnet(&mut m);
            assert_eq!(
                network
                    .service(&mut m, 80, XNET_STARTUP_EX_TARGET)
                    .unwrap()
                    .0,
                0
            );
            assert_eq!(network.snapshot().active_native_leases, expected);
        }
        m.last_pc = Some(0x82c8_0404);
        m.ctx.gpr[1] = 0x1020;
        m.ctx.gpr[3..7].copy_from_slice(&[1, 0x0202, 0x1100, u64::from(LAUNCH_SDK_REQUEST)]);
        let (_, receipt) = network.service(&mut m, 36, WSA_STARTUP_EX_TARGET).unwrap();
        let LaunchNetworkReceipt::Startup {
            native_version,
            native_highest_version,
            output_version_bytes,
            ..
        } = receipt
        else {
            panic!("native receipt missing")
        };
        assert_eq!(native_version, 0x0202);
        assert_eq!(
            m.memory.read::<2>(GuestAddr(0x1100), 2).unwrap(),
            output_version_bytes.unwrap()
        );
        assert_eq!(
            m.memory.read::<398>(GuestAddr(0x1102), 1).unwrap(),
            [0; 398]
        );
        assert!(native_highest_version >= 0x0202);
        let snapshot = network.snapshot();
        assert_eq!(snapshot.active_native_leases, 3);
        assert_eq!(snapshot.key_capacity, 4);
        assert_eq!(snapshot.registered_keys, 0);
        assert_eq!(snapshot.retained_config, Some(CONFIG));
        assert_eq!(snapshot.security, NetworkSecurityPolicy::RejectAllTransport);
    }

    #[test]
    fn native_failure_is_returned_without_config_output_or_lease_commit() {
        let (mut m, mut network) = fixture();
        let before = network.snapshot();
        xnet(&mut m);
        let (code, receipt) = network
            .service_with_startup(&mut m, 80, XNET_STARTUP_EX_TARGET, || {
                WinsockLease::startup(0)
            })
            .unwrap();
        assert_eq!(code, 10092);
        assert_eq!(
            receipt,
            LaunchNetworkReceipt::NativeStartupFailed {
                xnet: true,
                native_error: 10092
            }
        );
        assert_eq!(network.snapshot(), before);
        assert_eq!(m.memory.read::<13>(GuestAddr(0x1000), 1).unwrap(), CONFIG);
    }

    #[test]
    fn wsa_output_bounds_zeroing_and_sdk_are_validated_before_native_effect() {
        for failure in 0..5 {
            let (mut m, mut network) = fixture();
            xnet(&mut m);
            network.service(&mut m, 80, XNET_STARTUP_EX_TARGET).unwrap();
            m.last_pc = Some(0x82c8_0404);
            m.ctx.gpr[1] = 0x1020;
            m.ctx.gpr[3..7].copy_from_slice(&[1, 0x0202, 0x1100, u64::from(LAUNCH_SDK_REQUEST)]);
            match failure {
                0 => m.ctx.gpr[6] = 0,
                1 => m.ctx.gpr[4] = 2,
                2 => m.memory.write(GuestAddr(0x1200), [1], 1).unwrap(),
                3 => {
                    m.ctx.gpr[5] = 0x13fc;
                    m.ctx.gpr[1] = 0x131c;
                }
                _ => m.ctx.gpr[5] = 0x1104, // Wrong original frame offset.
            }
            let before = network.snapshot();
            let bytes = m.memory.read::<400>(GuestAddr(0x1100), 4).unwrap();
            assert!(
                network
                    .service_with_startup(&mut m, 36, WSA_STARTUP_EX_TARGET, || panic!(
                        "invalid WSA request reached OS"
                    ))
                    .is_err()
            );
            assert_eq!(network.snapshot(), before);
            assert_eq!(m.memory.read::<400>(GuestAddr(0x1100), 4).unwrap(), bytes);
        }
    }

    #[test]
    fn rejected_forms_never_call_native_startup() {
        for failure in 0..7 {
            let (mut m, mut network) = fixture();
            xnet(&mut m);
            match failure {
                0 => m.ctx.gpr[3] = 2,
                1 => m.ctx.gpr[5] = 0,
                2 => m.memory.write(GuestAddr(0x1001), [1], 1).unwrap(),
                3 => m.ctx.gpr[4] = 0xffff_ffff_0000_1000,
                4 => m.last_pc = Some(0x1000),
                5 => m.invalidate_gpr(5, 0x1234),
                _ => m.exclusive_single_thread = false,
            }
            let before = network.snapshot();
            assert!(
                network
                    .service_with_startup(&mut m, 80, XNET_STARTUP_EX_TARGET, || panic!(
                        "invalid form reached OS"
                    ))
                    .is_err()
            );
            assert_eq!(network.snapshot(), before);
        }
    }

    #[test]
    fn provider_module_identity_and_export_selector_are_strict() {
        let (mut m, mut network) = fixture();
        let foreign = NativeLaunchNetwork::bind().unwrap();
        m.last_pc = Some(0x82c8_0154);
        m.ctx.gpr[1] = 0x0ff0;
        m.ctx.gpr[3..5].copy_from_slice(&[0x8202_54fc, 0x1044]);
        network.service(&mut m, 405, 0x82d0_909c).unwrap();
        assert_eq!(
            m.memory.load_u32(GuestAddr(0x1044)).unwrap(),
            network.module.0
        );
        m.last_pc = Some(0x82c8_016c);
        m.ctx.gpr[3..6].copy_from_slice(&[u64::from(foreign.module.0), 80, 0x1040]);
        assert!(network.service(&mut m, 407, 0x82d0_8abc).is_err());
        assert_eq!(m.memory.load_u32(GuestAddr(0x1040)).unwrap(), 0);
        m.ctx.gpr[3] = u64::from(network.module.0);
        network.service(&mut m, 407, 0x82d0_8abc).unwrap();
        assert_eq!(
            m.memory.load_u32(GuestAddr(0x1040)).unwrap(),
            XNET_STARTUP_EX_TARGET
        );
        m.memory.store_u32(GuestAddr(0x1040), 0).unwrap();
        m.ctx.gpr[4] = 36; // Implemented, but not this original selector site.
        assert!(network.service(&mut m, 407, 0x82d0_8abc).is_err());
        assert_eq!(m.memory.load_u32(GuestAddr(0x1040)).unwrap(), 0);
        m.ctx.gpr[4] = 33; // Unimplemented wait is not an exported startup.
        m.ctx.gpr[5] = 0x1048;
        assert!(network.service(&mut m, 407, 0x82d0_8abc).is_err());
    }

    #[test]
    fn declared_profile_query_has_no_residual_argument_requirement_or_native_startup() {
        let (mut m, mut network) = fixture();
        m.last_pc = Some(0x82c8_0134);
        for register in 3..=12 {
            m.invalidate_gpr(register, 0x9876);
        }
        let result = network
            .service_with_startup(&mut m, 642, 0x82d0_812c, || {
                panic!("version query performed startup")
            })
            .unwrap();
        assert_eq!(result.0, LAUNCH_ABI_TARGET);
        assert_eq!(network.snapshot().active_native_leases, 0);
    }
}
