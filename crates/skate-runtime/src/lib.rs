//! Native Rust startup state and implemented guest service boundaries.
//! No host instruction interpreter or compatibility runtime is used.
#![forbid(unsafe_code)]

mod alertable_delay;
mod content_cache;
mod content_device;
mod content_files;
mod counted_strings;
mod critical_wait;
mod delay_wait;
mod event_signal;
mod event_wait;
pub mod host_thread;
mod input;
mod named_objects;
mod network;
mod network_event_wait;
mod notifications;
mod performance_frequency;
mod semaphore_wait;
mod synchronization;
mod system_telemetry;
mod thread_objects;
mod thread_runtime;
mod tick_count;
mod time;
mod timebase;
mod timer;
mod timer_wait;
mod title_address;
mod title_users;
mod tls;
pub mod video;
mod virtual_memory;

pub use alertable_delay::{
    AlertableDelayObservation, AlertableDelayRequest, NativeAlertableDelayReceipt,
};
pub use content_cache::{ContentCacheReadReceipt, ContentCacheReceipt, ContentCacheSnapshot};
pub use content_device::{
    ContentDeviceObservation, ContentDeviceQuery, ContentDeviceReceipt, NativeContentDeviceSnapshot,
};
pub use content_files::{ContentFileSnapshot, ContentFilesSnapshot};
pub use critical_wait::{
    CriticalSectionQueueSnapshot, CriticalSectionReceipt, CriticalSectionStep,
    CriticalSectionWaitRequest, CriticalSectionsSnapshot,
};
pub use delay_wait::{DelayWaitRequest, NativeDelayReceipt};
pub use event_wait::EventWaitRequest;
pub use input::{NativeInputKind, NativeInputReceipt};
pub use named_objects::{EventSignalReceipt, NamedObjectsSnapshot, SemaphoreReleaseReceipt};
pub use network::{
    LAUNCH_ABI_TARGET, LAUNCH_SDK_REQUEST, LaunchNetworkReceipt, LaunchNetworkSnapshot,
    NativeStartupReference, NetworkAbiProfile, NetworkOutputCoverage, NetworkSecurityPolicy,
    NetworkStartupRoute, TitleNetworkObservation, TitleNetworkReceipt, TitleNetworkRequest,
    TitleNetworkSnapshot, WSA_STARTUP_EX_TARGET, XNET_STARTUP_EX_TARGET,
};
pub use network_event_wait::{NetworkEventWaitReceipt, NetworkEventWaitRequest};
pub use notifications::{
    NativeNotificationReceipt, NativeNotificationsSnapshot, NotificationListenerSnapshot,
    StorageMembershipChange,
};
pub use performance_frequency::PerformanceFrequencyReceipt;
use ppc_runtime::{Fault, GuestAddr, Machine, Services};
pub use semaphore_wait::SemaphoreWaitRequest;
use serde::Serialize;
use skate_import::{
    loader::{LoaderInfo, inspect_loader},
    verify_xex,
    xex_image::extract_image,
};
use std::collections::BTreeMap;
pub use system_telemetry::{
    NativeSystemTelemetrySnapshot, SystemTelemetryKind, SystemTelemetryObservation,
    SystemTelemetryQuery, SystemTelemetryReceipt, SystemTelemetrySource,
};
pub use thread_objects::{ChildThreadObjectSnapshot, ThreadObjectsSnapshot, ThreadTransition};
pub use thread_runtime::{
    ChildThreadLayout, ChildThreadSnapshot, CommittedThreadSpawn, PreparedThreadSpawn,
    ThreadCreateRequest, ThreadExitRequest, ThreadResumeRequest, ThreadServiceRequest,
};
pub use tick_count::{NativeTickCountRead, NativeTickCountSnapshot};
pub use timebase::{SKATE2_TIMEBASE_HZ, TimebaseRead, TimebaseSnapshot};
pub use timer::{TimerArmReceipt, TimerWaitPoll};
pub use timer_wait::TimerWaitRequest;
pub use title_address::{
    NativeTitleAddressSnapshot, TitleAddressObservation, TitleAddressQuery, TitleAddressReceipt,
};
pub use title_users::{NativePcProfileKey, NativeTitleUserReceipt, NativeTitleUsersSnapshot};
pub use virtual_memory::PhysicalAllocationSnapshot;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Copy, Debug, Serialize)]
pub struct BootLayout {
    pub stack_base: u32,
    pub module: u32,
    pub module_export_cell: u32,
    pub xex_header: u32,
    pub tls: u32,
    pub processor_control: u32,
    pub initial_thread: u32,
    pub initial_thread_id: u32,
    /// Opaque native object-type identity; no console structure is fabricated.
    pub thread_type_identity: u32,
}
impl Default for BootLayout {
    fn default() -> Self {
        Self {
            stack_base: 0x70000000,
            module: 0x71000000,
            module_export_cell: 0x71001000,
            xex_header: 0x71100000,
            tls: 0x71200000,
            processor_control: 0x71300000,
            initial_thread: 0x71400000,
            initial_thread_id: 1,
            thread_type_identity: 0x71500000,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct ServiceCall {
    pub library: String,
    pub ordinal: u16,
    pub target: u32,
    pub arguments: Vec<Option<u32>>,
    pub result: Option<u64>,
    pub completed: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<ServiceOutput>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind")]
pub enum ServiceOutput {
    NativeInput {
        receipt: NativeInputReceipt,
    },
    NativeCriticalSection {
        receipt: CriticalSectionReceipt,
    },
    NativeTitleAddress {
        receipt: TitleAddressReceipt,
    },
    NativeSystemTelemetry {
        receipt: SystemTelemetryReceipt,
    },
    NativeContentDevice {
        receipt: ContentDeviceReceipt,
    },
    GuestU64 {
        address: u32,
        value: u64,
    },
    PhysicalAllocated {
        allocation: PhysicalAllocationSnapshot,
    },
    PhysicalFreed {
        allocation: PhysicalAllocationSnapshot,
    },
    NativeVideoMode {
        receipt: video::VideoModeReceipt,
    },
    TimerArmed {
        receipt: TimerArmReceipt,
    },
    EventSignaled {
        receipt: EventSignalReceipt,
    },
    SemaphoreReleased {
        receipt: SemaphoreReleaseReceipt,
    },
    ContentCacheConfigured {
        receipt: ContentCacheReceipt,
    },
    ContentCacheRead {
        receipt: ContentCacheReadReceipt,
    },
    LaunchNetwork {
        receipt: LaunchNetworkReceipt,
    },
    NativeTitleNetwork {
        receipt: TitleNetworkReceipt,
    },
    NativeDelay {
        receipt: NativeDelayReceipt,
    },
    NativeAlertableDelay {
        receipt: NativeAlertableDelayReceipt,
    },
    PerformanceFrequency {
        receipt: PerformanceFrequencyReceipt,
    },
    NetworkEventWait {
        receipt: NetworkEventWaitReceipt,
    },
    NativeNotification {
        receipt: NativeNotificationReceipt,
    },
    NativeTitleUser {
        receipt: NativeTitleUserReceipt,
    },
}

pub struct NativeKernel {
    imports: BTreeMap<u32, (String, u16)>,
    header_address: u32,
    header_size: u32,
    virtual_memory: virtual_memory::NativeVirtualMemory,
    tls: tls::NativeTls,
    named_objects: named_objects::NativeNamedObjects,
    content_files: content_files::NativeContentFiles,
    content_device: Option<content_device::NativeContentDevice>,
    system_telemetry: Option<system_telemetry::NativeSystemTelemetry>,
    title_address: Option<title_address::NativeTitleAddress>,
    timebase: timebase::NativeTimebase,
    tick_count: Option<tick_count::NativeTickCount>,
    delays: delay_wait::NativeDelays,
    alertable_delays: alertable_delay::NativeAlertableDelays,
    critical_sections: critical_wait::NativeCriticalSections,
    thread_objects: thread_objects::NativeThreadObjects,
    thread_runtime: thread_runtime::NativeThreadRuntime,
    // The shared process kernel outlives all child operations. Startup leases
    // are released only when this owned provider is finally dropped.
    launch_network: Option<network::NativeLaunchNetwork>,
    notifications: Option<notifications::NativeNotifications>,
    title_users: Option<title_users::NativeTitleUsers>,
    wait_notification_generation: u64,
    pub calls: Vec<ServiceCall>,
}

pub struct BootState {
    pub machine: Machine,
    pub kernel: NativeKernel,
    pub loader: LoaderInfo,
    pub layout: BootLayout,
}

impl BootState {
    /// Builds the supported executable's real initial image and TLS template.
    /// Only the known module-header field is mapped: other descriptor fields
    /// fault instead of being invented by zero-filling an unknown structure.
    pub fn from_xex(xex: &[u8]) -> Result<Self> {
        let identity = verify_xex(xex)?;
        let (image, _) = extract_image(xex)?;
        let image_size = u32::try_from(image.len())?;
        let loader = inspect_loader(xex, &image)?;
        let layout = BootLayout::default();
        let tls_offset = loader
            .tls
            .raw_data_address
            .checked_sub(loader.image_base)
            .ok_or("TLS source below image")? as usize;
        let mut tls = vec![0; (loader.tls.data_size + loader.tls.slot_count * 4) as usize];
        let raw = loader.tls.raw_data_size as usize;
        tls[..raw].copy_from_slice(
            image
                .get(tls_offset..tls_offset + raw)
                .ok_or("TLS source outside image")?,
        );
        let mut machine = Machine::default();
        // This boot runner owns one thread and does not schedule guest work or
        // callbacks concurrently. Native reconstructed atomic blocks require
        // this explicit execution contract; the general Machine defaults off.
        machine.exclusive_single_thread = true;
        machine.memory.map(GuestAddr(loader.image_base), image)?;
        machine.memory.map(
            GuestAddr(layout.stack_base),
            vec![0; loader.default_stack_size as usize],
        )?;
        machine.memory.map(
            GuestAddr(layout.xex_header),
            xex[..identity.payload_offset as usize].to_vec(),
        )?;
        machine.memory.map(
            GuestAddr(layout.module + 0x58),
            layout.xex_header.to_be_bytes().to_vec(),
        )?;
        machine.memory.map(
            GuestAddr(layout.module_export_cell),
            layout.module.to_be_bytes().to_vec(),
        )?;
        let thread_template = tls[..loader.tls.data_size as usize].to_vec();
        if !tls.is_empty() {
            machine.memory.map(GuestAddr(layout.tls), tls)?;
        }
        // Establish the reached fields for one initial, non-DPC title thread.
        // Other processor/thread fields remain unmapped until implemented.
        machine.memory.map_regions_atomic(vec![
            (
                GuestAddr(layout.processor_control),
                layout.tls.to_be_bytes().to_vec(),
            ),
            (
                GuestAddr(layout.processor_control + 0x100),
                layout.initial_thread.to_be_bytes().to_vec(),
            ),
            (GuestAddr(layout.processor_control + 0x150), vec![0; 4]),
            // The actual initial title thread is alive. Original 82C72648
            // reads +4's low byte, returning 259 while zero; it observes the
            // stored exit code only after a completed native thread exit.
            (
                GuestAddr(layout.initial_thread + thread_runtime::THREAD_SIGNAL_OFFSET),
                0_u32.to_be_bytes().to_vec(),
            ),
            (
                GuestAddr(layout.initial_thread + thread_runtime::THREAD_EXIT_CODE_OFFSET),
                thread_runtime::THREAD_STILL_ACTIVE.to_be_bytes().to_vec(),
            ),
            (GuestAddr(layout.initial_thread + 0x73), vec![1]),
            // Storage for the title thread's last-error word. On the reached
            // path translated SetLastError writes this before GetLastError
            // observes it; this allocation does not establish an initial API value.
            (GuestAddr(layout.initial_thread + 0x160), vec![0; 4]),
            // The runtime owns one title-thread identity. It is an opaque
            // guest ID, independent of the object address and host thread ID.
            (
                GuestAddr(layout.initial_thread + 0x14c),
                layout.initial_thread_id.to_be_bytes().to_vec(),
            ),
            (
                GuestAddr(layout.initial_thread + 0x68),
                (layout.tls + loader.tls.data_size).to_be_bytes().to_vec(),
            ),
        ])?;
        machine.ctx.gpr[13] = u64::from(layout.processor_control);
        let module_import = loader
            .libraries
            .iter()
            .filter(|l| l.name == "xboxkrnl.exe")
            .flat_map(|l| &l.imports)
            .find(|i| i.ordinal == 403 && i.thunk_address.is_none())
            .ok_or("supported executable module-handle import missing")?;
        machine.memory.store_u32(
            GuestAddr(module_import.value_address),
            layout.module_export_cell,
        )?;
        // Resolve the reached symbolic data import to a native type identity.
        // It is an opaque token, never a guessed X_OBJECT_TYPE memory layout.
        let thread_type_import = loader
            .libraries
            .iter()
            .filter(|library| library.name == "xboxkrnl.exe")
            .flat_map(|library| &library.imports)
            .find(|entry| entry.ordinal == 27 && entry.thunk_address.is_none())
            .ok_or("supported executable thread-object type import missing")?;
        if machine
            .memory
            .load_u32(GuestAddr(thread_type_import.value_address))?
            != 0x0001_001b
        {
            return Err("supported executable thread-object type import encoding mismatch".into());
        }
        machine.memory.store_u32(
            GuestAddr(thread_type_import.value_address),
            layout.thread_type_identity,
        )?;
        machine.ctx.gpr[1] = u64::from(layout.stack_base + loader.default_stack_size - 256);
        machine.ctx.lr = 0xffff_fffc;
        let imports = loader
            .libraries
            .iter()
            .flat_map(|library| {
                library.imports.iter().filter_map(|entry| {
                    entry
                        .thunk_address
                        .map(|address| (address, (library.name.clone(), entry.ordinal)))
                })
            })
            .collect();
        let kernel = NativeKernel {
            imports,
            header_address: layout.xex_header,
            header_size: identity.payload_offset,
            virtual_memory: virtual_memory::NativeVirtualMemory::for_title(
                loader.image_base,
                image_size,
                layout.stack_base,
                loader.default_stack_size,
            ),
            tls: tls::NativeTls::new(
                loader.tls.slot_count,
                layout.initial_thread,
                layout.tls + loader.tls.data_size,
            )?,
            named_objects: named_objects::NativeNamedObjects::new(layout.initial_thread),
            content_files: content_files::NativeContentFiles::default(),
            content_device: None,
            system_telemetry: None,
            title_address: None,
            timebase: timebase::NativeTimebase::default(),
            tick_count: None,
            delays: delay_wait::NativeDelays::default(),
            alertable_delays: alertable_delay::NativeAlertableDelays::default(),
            critical_sections: critical_wait::NativeCriticalSections::default(),
            thread_objects: thread_objects::NativeThreadObjects::new(
                layout.initial_thread,
                layout.thread_type_identity,
            ),
            thread_runtime: thread_runtime::NativeThreadRuntime::new(
                thread_template,
                loader.tls.slot_count,
                loader.default_stack_size,
            ),
            calls: Vec::new(),
            launch_network: None,
            notifications: None,
            title_users: None,
            wait_notification_generation: 0,
        };
        Ok(Self {
            machine,
            kernel,
            loader,
            layout,
        })
    }
}

impl NativeKernel {
    /// Successful timer arms and event signals change this revision. Process
    /// frontends notify parked hosts after a change, not after ordinary calls.
    pub fn wait_notification_generation(&self) -> u64 {
        self.wait_notification_generation
    }
    pub fn thread_objects_snapshot(&self) -> ThreadObjectsSnapshot {
        self.thread_objects.snapshot()
    }
    /// Samples from the real monotonic clock owned by this native title kernel.
    pub fn timebase_snapshot(&self) -> TimebaseSnapshot {
        self.timebase.snapshot()
    }

    /// Explicitly expose only files listed by this imported title's manifest.
    /// Unsupported guest file operations remain unavailable after mounting.
    pub fn mount_game_content(&mut self, root: impl AsRef<std::path::Path>) -> std::io::Result<()> {
        if self.content_device.is_some() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "registered content device prevents remounting its imported root",
            ));
        }
        self.content_files.mount(root.as_ref())
    }

    pub fn content_files_snapshot(&self) -> ContentFilesSnapshot {
        self.content_files.snapshot()
    }

    /// Owned native title objects and their completed transition audit.
    pub fn named_objects_snapshot(&self) -> NamedObjectsSnapshot {
        self.named_objects.snapshot()
    }
    /// Actual XEX optional-header semantics. Absence is a genuine NULL result;
    /// malformed or foreign headers fail rather than fabricating metadata.
    fn image_header_field(
        &self,
        machine: &Machine,
        address: u32,
        key: u32,
        target: u32,
    ) -> std::result::Result<u32, Fault> {
        if address != self.header_address {
            return Err(Fault::ServiceUnavailable { target });
        }
        if machine.memory.load_u32(GuestAddr(address))? != u32::from_be_bytes(*b"XEX2") {
            return Err(Fault::ServiceUnavailable { target });
        }
        let count = machine.memory.load_u32(GuestAddr(address + 20))?;
        if count > 4096 || 24_u64 + u64::from(count) * 8 > u64::from(self.header_size) {
            return Err(Fault::ServiceUnavailable { target });
        }
        for i in 0..count {
            let entry = address + 24 + i * 8;
            if machine.memory.load_u32(GuestAddr(entry))? != key {
                continue;
            }
            let value = machine.memory.load_u32(GuestAddr(entry + 4))?;
            return match key & 0xff {
                0 => Ok(value),
                1 => Ok(entry + 4),
                words => {
                    let size = if words == 0xff {
                        if value > self.header_size.saturating_sub(4) {
                            return Err(Fault::ServiceUnavailable { target });
                        }
                        machine.memory.load_u32(GuestAddr(address + value))?
                    } else {
                        words * 4
                    };
                    if size == 0 || u64::from(value) + u64::from(size) > u64::from(self.header_size)
                    {
                        Err(Fault::ServiceUnavailable { target })
                    } else {
                        Ok(address + value)
                    }
                }
            };
        }
        Ok(0)
    }
}

impl Services for NativeKernel {
    fn checkpoint(&mut self, machine: &mut Machine, pc: u32) -> std::result::Result<(), Fault> {
        self.refresh_native_tick_count(machine, pc)
    }
    fn read_timebase(
        &mut self,
        _machine: &mut Machine,
        pc: u32,
    ) -> std::result::Result<u64, Fault> {
        self.timebase
            .read(pc)
            .map_err(|_| Fault::TimebaseUnavailable { pc })
    }

    fn call(&mut self, machine: &mut Machine, target: u32) -> std::result::Result<(), Fault> {
        let (library, ordinal) = self
            .imports
            .get(&target)
            .cloned()
            .ok_or(Fault::ServiceUnavailable { target })?;
        let argument_count = match (library.as_str(), ordinal) {
            ("xam.xex", 400 | 401) => 3,
            ("xam.xex", 402) => 6,
            ("xam.xex", 642) => 0,
            ("xboxkrnl.exe", 131) => 0,
            ("xboxkrnl.exe", 90) => 3,
            ("xam.xex", 80) => 3,
            ("xam.xex", 36) => 4,
            ("xam.xex", 650) => 2,
            ("xam.xex", 651) => 4,
            ("xam.xex", 528) => 1,
            ("xam.xex", 522) => 3,
            ("xam.xex", 750) => 8,
            ("xam.xex", 606) => 2,
            ("xboxkrnl.exe", 207) => 1,
            ("xboxkrnl.exe", 293 | 304) => 1,
            ("xboxkrnl.exe", 405) => 2,
            ("xboxkrnl.exe", 407) => 3,
            ("xam.xex", 977) => 1,
            ("xboxkrnl.exe", 309 | 310) => 1,
            ("xboxkrnl.exe", 33 | 246) => 2,
            ("xboxkrnl.exe", 243) => 3,
            ("xboxkrnl.exe", 13) => 7,
            ("xboxkrnl.exe", 186 | 223) => 6,
            ("xboxkrnl.exe", 210 | 240 | 250) => 8,
            _ => 5,
        };
        let mut observed_arguments: Vec<_> = (0..argument_count)
            .map(|i| {
                machine
                    .gpr_known(3 + i)
                    .then_some(machine.ctx.gpr[3 + i] as u32)
            })
            .collect();
        if library == "xboxkrnl.exe" && ordinal == 210 {
            // Ninth console parameter is a word at SP+0x54. Preserve unknown
            // stack state in the call record; validation below still faults.
            observed_arguments.push(if machine.gpr_known(1) {
                (machine.ctx.gpr[1] as u32)
                    .checked_add(0x54)
                    .and_then(|address| machine.memory.load_u32(GuestAddr(address)).ok())
            } else {
                None
            });
        }
        self.calls.push(ServiceCall {
            library: library.clone(),
            ordinal,
            target,
            arguments: observed_arguments,
            result: None,
            completed: false,
            outputs: Vec::new(),
        });
        // Validate only actual inputs. Volatile registers outside a service's
        // contract may remain unknown without fabricating values in evidence.
        let required = match (library.as_str(), ordinal) {
            ("xam.xex", 400 | 401) => (0b111 << 3) | (1 << 13) | (1 << 1),
            ("xam.xex", 402) => (0b11_1111 << 3) | (1 << 13) | (1 << 1),
            ("xam.xex", 642) => 1 << 13,
            ("xboxkrnl.exe", 131) => 1 << 13,
            ("xam.xex", 80) => (0b111 << 3) | (1 << 13) | (1 << 1),
            ("xam.xex", 36) => (0b1111 << 3) | (1 << 13) | (1 << 1),
            ("xam.xex", 650) => (0b11 << 3) | (1 << 13) | (1 << 1),
            ("xam.xex", 651) => (0b1111 << 3) | (1 << 13) | (1 << 1),
            ("xam.xex", 528) => (1 << 3) | (1 << 13) | (1 << 1),
            ("xam.xex", 522) => (0b111 << 3) | (1 << 13) | (1 << 1),
            ("xam.xex", 750) => (0xff << 3) | (1 << 13) | (1 << 1),
            ("xboxkrnl.exe", 405) => (0b11 << 3) | (1 << 13) | (1 << 1),
            ("xboxkrnl.exe", 407) => (0b111 << 3) | (1 << 13) | (1 << 1),
            ("xam.xex", 977) => 1 << 3,
            ("xboxkrnl.exe", 33) => 0b11 << 3,
            ("xboxkrnl.exe", 132 | 198 | 302 | 404) => 1 << 3,
            ("xboxkrnl.exe", 299 | 300 | 303) => (1 << 3) | (1 << 4),
            ("xboxkrnl.exe", 309) => 1 << 3,
            ("xboxkrnl.exe", 204) => 0b1_1111 << 3,
            ("xboxkrnl.exe", 186) => 0b11_1111 << 3,
            ("xboxkrnl.exe", 189) => 0b11 << 3,
            ("xboxkrnl.exe", 102 | 338) => 1 << 13,
            ("xboxkrnl.exe", 293 | 304 | 339 | 340) => (1 << 3) | (1 << 13),
            ("xboxkrnl.exe", 341) => (1 << 3) | (1 << 4) | (1 << 13),
            ("xboxkrnl.exe", 207) => 1 << 3,
            ("xboxkrnl.exe", 210) => (0xff << 3) | (1 << 1),
            ("xboxkrnl.exe", 223) => 0b11_1111 << 3,
            ("xboxkrnl.exe", 240) => 0xff << 3,
            ("xboxkrnl.exe", 231) => (0b11 << 3) | (1 << 13),
            ("xboxkrnl.exe", 232 | 247) => 0b1_1111 << 3,
            ("xboxkrnl.exe", 212 | 218) => (0b111 << 3) | (1 << 13),
            ("xboxkrnl.exe", 209 | 213) => 0b1111 << 3,
            ("xboxkrnl.exe", 215) => 0b111 << 3,
            ("xboxkrnl.exe", 242) => (0b11 << 3) | (1 << 13),
            ("xboxkrnl.exe", 243) => (0b111 << 3) | (1 << 13),
            ("xboxkrnl.exe", 253) => (0b1111 << 3) | (1 << 13),
            ("xboxkrnl.exe", 246) => (0b11 << 3) | (1 << 13),
            ("xboxkrnl.exe", 250) => (0xff << 3) | (1 << 13),
            ("xboxkrnl.exe", 272 | 151) => (0b111 << 3) | (1 << 13),
            ("xboxkrnl.exe", 153) => (0b11 << 3) | (1 << 13),
            ("xboxkrnl.exe", 261) => (1 << 3) | (1 << 13),
            ("xboxkrnl.exe", 310) => (1 << 3) | (1 << 13),
            _ => return Err(Fault::ServiceUnavailable { target }),
        };
        machine.require_known_gprs(required)?;
        if required & (1 << 13) != 0 && self.thread_runtime.has_children() {
            self.thread_objects.validate_current(machine, target)?;
        }
        let arguments = std::array::from_fn(|i| machine.ctx.gpr[3 + i] as u32);
        let result = if matches!(
            (library.as_str(), ordinal),
            ("xam.xex", 642 | 80 | 36) | ("xboxkrnl.exe", 405 | 407)
        ) {
            let call = self.calls.last_mut().expect("call recorded");
            call.outputs
                .try_reserve(1)
                .map_err(|_| Fault::ServiceUnavailable { target })?;
            let provider = self
                .launch_network
                .as_mut()
                .ok_or(Fault::ServiceUnavailable { target })?;
            let (result, receipt) = provider.service(machine, ordinal, target)?;
            self.calls
                .last_mut()
                .expect("call recorded")
                .outputs
                .push(ServiceOutput::LaunchNetwork { receipt });
            Some(u64::from(result))
        } else if library == "xam.xex" && ordinal == 750 {
            Some(u64::from(
                self.achievement_enumerator_service(machine, target)?,
            ))
        } else if library == "xam.xex" && matches!(ordinal, 528 | 522) {
            Some(u64::from(
                self.title_user_service(machine, ordinal, target)?,
            ))
        } else if (library == "xam.xex" && matches!(ordinal, 650 | 651))
            || (library == "xboxkrnl.exe"
                && ordinal == 207
                && notifications::NativeNotifications::is_handle_namespace(arguments[0]))
        {
            Some(u64::from(
                self.notification_service(machine, ordinal, target)?,
            ))
        } else if library == "xboxkrnl.exe" && ordinal == 131 {
            let receipt = self.performance_frequency(machine, target)?;
            self.calls
                .last_mut()
                .expect("call recorded")
                .outputs
                .try_reserve(1)
                .map_err(|_| Fault::ServiceUnavailable { target })?;
            let frequency = receipt.frequency_hz;
            self.calls
                .last_mut()
                .expect("call recorded")
                .outputs
                .push(ServiceOutput::PerformanceFrequency { receipt });
            Some(frequency)
        } else if ordinal == 186 {
            let inputs = std::array::from_fn(|i| machine.ctx.gpr[3 + i] as u32);
            let pointer = self
                .virtual_memory
                .allocate_physical(machine, inputs, target)?;
            if pointer != 0 {
                let allocation = self
                    .virtual_memory
                    .physical_allocation_snapshot(pointer as u32)
                    .expect("successful physical allocation has ownership metadata");
                self.calls
                    .last_mut()
                    .expect("call recorded")
                    .outputs
                    .push(ServiceOutput::PhysicalAllocated { allocation });
            }
            Some(pointer)
        } else if ordinal == 189 {
            let allocation = self
                .virtual_memory
                .physical_allocation_snapshot(arguments[1]);
            self.virtual_memory
                .free_physical(machine, [arguments[0], arguments[1]], target)?;
            let allocation = allocation.expect("successful physical free had ownership metadata");
            self.calls
                .last_mut()
                .expect("call recorded")
                .outputs
                .push(ServiceOutput::PhysicalFreed { allocation });
            // No status return is established for this original void-use path.
            None
        } else {
            let word_result = match (library.as_str(), ordinal) {
                ("xam.xex", 400..=402) => {
                    self.calls
                        .last_mut()
                        .expect("call recorded")
                        .outputs
                        .try_reserve(1)
                        .map_err(|_| Fault::ServiceUnavailable { target })?;
                    let receipt = input::service(machine, ordinal, target)?;
                    let status = receipt.native_status;
                    let allowed = receipt.status_return_allowed;
                    self.calls
                        .last_mut()
                        .expect("call recorded")
                        .outputs
                        .push(ServiceOutput::NativeInput { receipt });
                    // The normal capabilities caller reads an unsourced stack
                    // subtype after error. Preserve the real error receipt but
                    // do not complete that original call or modify r3/memory.
                    if !allowed {
                        return Err(Fault::ServiceUnavailable { target });
                    }
                    Some(status)
                }
                ("xam.xex", 977) => {
                    // BootState verifies the supported XEX before constructing
                    // this kernel. The adapter additionally requires one of
                    // the six verified call sites and its original BL word.
                    let receipt = video::query_native_wide_desktop(machine, target)?;
                    self.calls
                        .last_mut()
                        .expect("call recorded")
                        .outputs
                        .push(ServiceOutput::NativeVideoMode { receipt });
                    // Void API: the adapter invalidates r3 after the complete
                    // output commit; no successful status is fabricated.
                    None
                }
                ("xboxkrnl.exe", 310) => {
                    self.notify_thread_name(machine, target)?;
                    None
                }
                ("xboxkrnl.exe", 309) => Some(
                    native_platform::status::nt_status_to_dos_error(arguments[0])
                        .map_err(|_| Fault::ServiceUnavailable { target })?,
                ),
                ("xboxkrnl.exe", 33) => {
                    if !machine.exclusive_single_thread {
                        return Err(Fault::ServiceUnavailable { target });
                    }
                    for value in &machine.ctx.gpr[3..5] {
                        if *value != u64::from(*value as u32)
                            && *value != *value as u32 as i32 as i64 as u64
                        {
                            return Err(Fault::ServiceUnavailable { target });
                        }
                    }
                    self.calls
                        .last_mut()
                        .expect("call recorded")
                        .outputs
                        .try_reserve(1)
                        .map_err(|_| Fault::ServiceUnavailable { target })?;
                    let receipt = self
                        .content_files
                        .configure_cache([arguments[0], arguments[1]], target)?;
                    self.calls
                        .last_mut()
                        .expect("call recorded")
                        .outputs
                        .push(ServiceOutput::ContentCacheConfigured { receipt });
                    Some(0)
                }
                ("xboxkrnl.exe", 246) => {
                    self.signal_event(machine, target)?;
                    Some(0)
                }
                ("xboxkrnl.exe", 243) => Some(self.release_semaphore(machine, target)?),
                ("xboxkrnl.exe", 250) => {
                    self.thread_objects.validate_current(machine, target)?;
                    let next = self
                        .wait_notification_generation
                        .checked_add(1)
                        .ok_or(Fault::ServiceUnavailable { target })?;
                    for value in &machine.ctx.gpr[3..11] {
                        if *value != u64::from(*value as u32)
                            && *value != *value as u32 as i32 as i64 as u64
                        {
                            return Err(Fault::ServiceUnavailable { target });
                        }
                    }
                    self.calls
                        .last_mut()
                        .expect("call recorded")
                        .outputs
                        .try_reserve(1)
                        .map_err(|_| Fault::ServiceUnavailable { target })?;
                    let inputs = std::array::from_fn(|i| machine.ctx.gpr[3 + i] as u32);
                    let receipt = self.named_objects.arm_timer(machine, inputs, target)?;
                    self.wait_notification_generation = next;
                    self.calls
                        .last_mut()
                        .expect("call recorded")
                        .outputs
                        .push(ServiceOutput::TimerArmed { receipt });
                    Some(0)
                }
                ("xboxkrnl.exe", 272 | 261 | 153 | 151) => self.thread_objects.service(
                    machine,
                    &self.named_objects,
                    ordinal,
                    arguments,
                    target,
                )?,
                ("xboxkrnl.exe", 207)
                    if content_files::NativeContentFiles::is_file_handle_namespace(
                        arguments[0],
                    ) =>
                {
                    if !machine.exclusive_single_thread {
                        return Err(Fault::ServiceUnavailable { target });
                    }
                    Some(self.content_files.close(arguments[0]))
                }
                ("xboxkrnl.exe", 210 | 223 | 231 | 232 | 240 | 247) => {
                    let inputs = std::array::from_fn(|i| machine.ctx.gpr[3 + i] as u32);
                    let before = self.content_files.cache_read_receipt().map(|r| r.sequence);
                    if ordinal == 240 {
                        self.calls
                            .last_mut()
                            .expect("call recorded")
                            .outputs
                            .try_reserve(1)
                            .map_err(|_| Fault::ServiceUnavailable { target })?;
                    }
                    let result = self
                        .content_files
                        .service(machine, ordinal, inputs, target)?;
                    if ordinal == 240
                        && let Some(receipt) = self.content_files.cache_read_receipt()
                        && Some(receipt.sequence) != before
                    {
                        self.calls.last_mut().expect("call recorded").outputs.push(
                            ServiceOutput::ContentCacheRead {
                                receipt: receipt.clone(),
                            },
                        );
                    }
                    Some(result)
                }
                ("xboxkrnl.exe", 207 | 209 | 212 | 213 | 215 | 218 | 242 | 253) => Some(
                    self.named_objects
                        .service(machine, ordinal, arguments, target)?,
                ),
                ("xboxkrnl.exe", 132) => {
                    let value = time::query_system_time(machine, arguments[0], target)?;
                    self.calls.last_mut().expect("call recorded").outputs.push(
                        ServiceOutput::GuestU64 {
                            address: arguments[0],
                            value,
                        },
                    );
                    None
                }
                ("xboxkrnl.exe", 338) => Some(self.tls.allocate(machine, target)?),
                ("xboxkrnl.exe", 339) => Some(self.tls.free(machine, arguments[0], target)?),
                ("xboxkrnl.exe", 340) => Some(self.tls.get(machine, arguments[0], target)?),
                ("xboxkrnl.exe", 341) => {
                    Some(self.tls.set(machine, arguments[0], arguments[1], target)?)
                }
                ("xboxkrnl.exe", 404) => {
                    let mask = 1_u32
                        .checked_shl(arguments[0])
                        .ok_or(Fault::ServiceUnavailable { target })?;
                    let flags =
                        self.image_header_field(machine, self.header_address, 0x00030000, target)?;
                    Some(u32::from(flags & mask != 0))
                }
                ("xboxkrnl.exe", 102) => {
                    Some(synchronization::current_process_type(machine, target)?)
                }
                ("xboxkrnl.exe", 204) => {
                    Some(self.virtual_memory.allocate(machine, arguments, target)?)
                }
                ("xboxkrnl.exe", 198) => Some(self.virtual_memory.query_statistics(
                    machine,
                    arguments[0],
                    target,
                )?),
                ("xboxkrnl.exe", 293) => {
                    if self.has_critical_waiters(arguments[0]) {
                        self.critical_section_recorded(
                            machine,
                            target,
                            293,
                            self.calls.len() - 1,
                            false,
                        )?;
                    } else {
                        synchronization::enter_critical_section(machine, arguments[0], target)?;
                    }
                    None
                }
                ("xboxkrnl.exe", 299) => {
                    Some(self.image_header_field(machine, arguments[0], arguments[1], target)?)
                }
                ("xboxkrnl.exe", 300) => {
                    counted_strings::initialize_ansi(machine, arguments[0], arguments[1], target)?;
                    None
                }
                ("xboxkrnl.exe", 302) => {
                    if self.has_critical_waiters(arguments[0]) {
                        return Err(Fault::ServiceUnavailable { target });
                    }
                    synchronization::initialize_critical_section(machine, arguments[0])?;
                    None
                }
                ("xboxkrnl.exe", 303) => {
                    if self.has_critical_waiters(arguments[0]) {
                        return Err(Fault::ServiceUnavailable { target });
                    }
                    Some(synchronization::initialize_critical_section_with_spin(
                        machine,
                        arguments[0],
                        arguments[1],
                        target,
                    )?)
                }
                ("xboxkrnl.exe", 304) => {
                    if self.has_critical_waiters(arguments[0]) {
                        self.critical_section_recorded(
                            machine,
                            target,
                            304,
                            self.calls.len() - 1,
                            false,
                        )?;
                    } else {
                        synchronization::leave_critical_section(machine, arguments[0], target)?;
                    }
                    None
                }
                _ => return Err(Fault::ServiceUnavailable { target }),
            };
            word_result.map(u64::from)
        };
        if let Some(result) = result {
            machine.ctx.gpr[3] = result;
            machine.mark_gprs_known(1 << 3);
        }
        let call = self.calls.last_mut().expect("call recorded");
        call.result = result;
        call.completed = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_input_unbound_caller_never_completes_or_queries_hardware() {
        let (mut m, mut kernel) = fixture();
        m.exclusive_single_thread = true;
        m.ctx.gpr[13] = 0x8000;
        m.ctx.gpr[3] = 0;
        m.ctx.gpr[4] = 1;
        m.ctx.gpr[5] = 0x1050;
        m.last_pc = None;
        for (ordinal, target, count) in [
            (400, 0x82d0_836c, 3),
            (401, 0x82d0_837c, 3),
            (402, 0x82d0_838c, 6),
        ] {
            kernel.imports.insert(target, ("xam.xex".into(), ordinal));
            let before = m.ctx.gpr;
            assert!(kernel.call(&mut m, target).is_err());
            assert_eq!(m.ctx.gpr, before);
            let call = kernel.calls.last().unwrap();
            assert_eq!(call.arguments.len(), count);
            assert!(!call.completed);
            assert_eq!(call.result, None);
            assert!(call.outputs.is_empty());
        }
    }

    #[cfg(windows)]
    #[test]
    fn native_launch_network_routes_owned_exports_and_preserves_the_next_gates() {
        let (mut m, mut k) = fixture();
        m.exclusive_single_thread = true;
        m.ctx.gpr[13] = 0x8000;
        m.memory.map(GuestAddr(0x3000), vec![0; 1024]).unwrap();
        m.memory
            .write(
                GuestAddr(0x3000),
                [13, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0],
                1,
            )
            .unwrap();
        m.memory
            .map(GuestAddr(0x8202_54fc), b"xam.xex\0".to_vec())
            .unwrap();
        for (pc, word) in [
            (0x82c8_0134, 0x4808_7ff9_u32),
            (0x82c8_0390, 0x4808_7d9d),
            (0x82c8_0154, 0x4808_8f49),
            (0x82c8_03b0, 0x4808_8ced),
            (0x82c8_016c, 0x4808_8951),
            (0x82c8_03c8, 0x4808_86f5),
            (0x82c8_01a4, 0x4e80_0421),
            (0x82c8_0404, 0x4e80_0421),
        ] {
            m.memory
                .map(GuestAddr(pc), word.to_be_bytes().to_vec())
                .unwrap();
        }
        for (target, library, ordinal) in [
            (0x82d0_812c, "xam.xex", 642),
            (0x82d0_909c, "xboxkrnl.exe", 405),
            (0x82d0_8abc, "xboxkrnl.exe", 407),
            (0x82d0_8eec, "xam.xex", 33),
            (0x82d0_81fc, "xam.xex", 650),
        ] {
            k.imports.insert(target, (library.into(), ordinal));
        }
        m.last_pc = Some(0x82c8_0134);
        assert!(k.call(&mut m, 0x82d0_812c).is_err());
        assert!(!k.calls.last().unwrap().completed);
        k.enable_skate2_launch_network_profile().unwrap();
        assert!(k.enable_skate2_launch_network_profile().is_err());
        for register in 3..=12 {
            m.invalidate_gpr(register, 0x1234);
        }
        k.call(&mut m, 0x82d0_812c).unwrap();
        assert_eq!(m.ctx.gpr[3], u64::from(LAUNCH_ABI_TARGET));
        assert!(k.calls.last().unwrap().arguments.is_empty());
        assert_eq!(k.launch_network_snapshot().unwrap().active_native_leases, 0);
        m.ctx.gpr[1] = 0x2ff0;
        m.ctx.gpr[3..5].copy_from_slice(&[0x8202_54fc, 0x3044]);
        m.mark_gprs_known((1 << 1) | (0b11 << 3));
        m.last_pc = Some(0x82c8_0154);
        k.call(&mut m, 0x82d0_909c).unwrap();
        let module = m.memory.load_u32(GuestAddr(0x3044)).unwrap();
        m.ctx.gpr[3..6].copy_from_slice(&[u64::from(module), 80, 0x3040]);
        m.mark_gprs_known(0b111 << 3);
        m.last_pc = Some(0x82c8_016c);
        k.call(&mut m, 0x82d0_8abc).unwrap();
        assert_eq!(
            m.memory.load_u32(GuestAddr(0x3040)).unwrap(),
            XNET_STARTUP_EX_TARGET
        );
        for _ in 0..2 {
            m.ctx.gpr[1] = 0x2f40;
            m.ctx.gpr[3..6].copy_from_slice(&[1, 0x3000, u64::from(LAUNCH_SDK_REQUEST)]);
            m.last_pc = Some(0x82c8_01a4);
            k.call(&mut m, XNET_STARTUP_EX_TARGET).unwrap();
            assert_eq!(m.ctx.gpr[3], 0);
        }
        m.ctx.gpr[1] = 0x2ff0;
        m.ctx.gpr[3..5].copy_from_slice(&[0x8202_54fc, 0x3044]);
        m.last_pc = Some(0x82c8_03b0);
        k.call(&mut m, 0x82d0_909c).unwrap();
        m.memory.store_u32(GuestAddr(0x3040), 0).unwrap();
        m.ctx.gpr[3..6].copy_from_slice(&[u64::from(module), 36, 0x3040]);
        m.last_pc = Some(0x82c8_03c8);
        k.call(&mut m, 0x82d0_8abc).unwrap();
        assert_eq!(
            m.memory.load_u32(GuestAddr(0x3040)).unwrap(),
            WSA_STARTUP_EX_TARGET
        );
        m.ctx.gpr[1] = 0x3020;
        m.memory.store_u32(GuestAddr(0x3098), 0x82c6_50c8).unwrap();
        m.ctx.gpr[3..7].copy_from_slice(&[1, 0x0202, 0x3100, u64::from(LAUNCH_SDK_REQUEST)]);
        m.mark_gprs_known(0b1111 << 3);
        m.last_pc = Some(0x82c8_0404);
        k.call(&mut m, WSA_STARTUP_EX_TARGET).unwrap();
        assert_eq!(m.memory.read::<2>(GuestAddr(0x3100), 2).unwrap(), [2, 2]);
        assert_eq!(
            m.memory.read::<398>(GuestAddr(0x3102), 1).unwrap(),
            [0; 398]
        );
        let before = k.launch_network_snapshot().unwrap();
        assert_eq!(before.active_native_leases, 3);
        for target in [0x82d0_8eec, 0x82d0_81fc] {
            assert!(k.call(&mut m, target).is_err());
            assert!(!k.calls.last().unwrap().completed);
            assert_eq!(k.launch_network_snapshot().unwrap(), before);
        }
    }

    #[cfg(windows)]
    #[test]
    fn cache_configuration_checks_two_actual_inputs_before_real_allocation() {
        let (mut m, mut k) = fixture();
        let target = 0x2240;
        k.imports.insert(target, ("xboxkrnl.exe".into(), 33));
        m.exclusive_single_thread = true;
        m.ctx.gpr[3..5].copy_from_slice(&[0, 256]);
        m.invalidate_gpr(5, 0x1234); // Not an input to this verified call.
        k.call(&mut m, target).unwrap();
        assert_eq!(m.ctx.gpr[3], 0);
        assert_eq!(m.gpr_unknown_origin(5), Some(0x1234));
        let call = k.calls.last().unwrap();
        assert_eq!(call.arguments, [Some(0), Some(256)]);
        let [ServiceOutput::ContentCacheConfigured { receipt }] = call.outputs.as_slice() else {
            panic!("missing allocation receipt");
        };
        assert_eq!(receipt.generation, 1);
        assert_eq!(receipt.payload_capacity_bytes, 1_048_576);
        assert_eq!(receipt.previous_capacity_bytes, 0);
        let before = k.content_files_snapshot();
        for case in 0..5 {
            m.exclusive_single_thread = true;
            m.ctx.gpr[3..5].copy_from_slice(&[0, 256]);
            m.mark_gprs_known(0b11 << 3);
            match case {
                0 => m.ctx.gpr[3] = 1,
                1 => m.ctx.gpr[4] = 257,
                2 => m.ctx.gpr[4] |= 1_u64 << 40,
                3 => m.invalidate_gpr(4, 0x5678),
                _ => m.exclusive_single_thread = false,
            }
            let registers = m.ctx.gpr;
            assert!(k.call(&mut m, target).is_err());
            assert_eq!(m.ctx.gpr, registers);
            assert_eq!(k.content_files_snapshot(), before);
            let call = k.calls.last().unwrap();
            assert!(!call.completed && call.result.is_none() && call.outputs.is_empty());
        }
    }

    #[cfg(windows)]
    #[test]
    fn actual_cached_reads_emit_unique_receipts_without_reusing_prior_read_audit() {
        let mut content = content_files::tests::Fixture::new();
        let (_, mut k) = fixture();
        let mut m = std::mem::take(&mut content.machine);
        k.mount_game_content(&content.root).unwrap();
        for (target, ordinal) in [(0x2200, 223), (0x2210, 240), (0x2220, 207), (0x2240, 33)] {
            k.imports.insert(target, ("xboxkrnl.exe".into(), ordinal));
        }
        m.ctx.gpr[3..5].copy_from_slice(&[0, 256]);
        k.call(&mut m, 0x2240).unwrap();
        m.ctx.gpr[3..9].copy_from_slice(&[0x1000, 0x100001, 0x1020, 0x1010, 1, 0x60]);
        k.call(&mut m, 0x2200).unwrap();
        let handle = m.memory.load_u32(GuestAddr(0x1000)).unwrap();
        m.memory.store_u64(GuestAddr(0x1400), 0).unwrap();
        for sequence in 1..=2 {
            m.ctx.gpr[3..11].copy_from_slice(&[
                u64::from(handle),
                0,
                0,
                0,
                0x1010,
                0x1300,
                8,
                0x1400,
            ]);
            k.call(&mut m, 0x2210).unwrap();
            assert_eq!(
                m.memory.read::<8>(GuestAddr(0x1300), 1).unwrap(),
                *b"original"
            );
            let [ServiceOutput::ContentCacheRead { receipt }] =
                k.calls.last().unwrap().outputs.as_slice()
            else {
                panic!("missing read receipt");
            };
            assert_eq!(receipt.sequence, sequence);
            assert_eq!(receipt.read_bytes, 8);
            assert_eq!(receipt.hit_blocks, u64::from(sequence == 2));
            assert_eq!(receipt.miss_blocks, u64::from(sequence == 1));
            assert_eq!(receipt.host_read_bytes == 0, sequence == 2);
            assert_eq!(k.content_files_snapshot().handles[0].position, 8);
        }
        for (input_handle, length) in [(handle, 0), (0, 8)] {
            m.ctx.gpr[3..11].copy_from_slice(&[
                u64::from(input_handle),
                0,
                0,
                0,
                0x1010,
                0x1300,
                length,
                0x1400,
            ]);
            k.call(&mut m, 0x2210).unwrap();
            assert!(k.calls.last().unwrap().outputs.is_empty());
        }
        m.ctx.gpr[3] = u64::from(handle);
        k.call(&mut m, 0x2220).unwrap();
        assert_eq!(k.content_files_snapshot().cache.unwrap().resident_blocks, 0);
    }

    #[test]
    fn native_file_dispatch_guards_console_registers_and_routes_owned_close() {
        let mut content = content_files::tests::Fixture::new();
        let (_, mut kernel) = fixture();
        let mut machine = std::mem::take(&mut content.machine);
        kernel.mount_game_content(&content.root).unwrap();
        for (target, ordinal) in [(0x2200, 223), (0x2210, 240), (0x2220, 207), (0x2230, 210)] {
            kernel
                .imports
                .insert(target, ("xboxkrnl.exe".into(), ordinal));
        }
        for (i, value) in [0x1000_u32, 0x100001, 0x1020, 0x1010, 1, 0x60]
            .iter()
            .enumerate()
        {
            machine.ctx.gpr[3 + i] = u64::from(*value);
        }
        machine.invalidate_gpr(8, 0x1234);
        assert!(kernel.call(&mut machine, 0x2200).is_err());
        assert_eq!(kernel.calls.last().unwrap().arguments.len(), 6);
        assert_eq!(kernel.calls.last().unwrap().arguments[5], None);
        assert!(kernel.content_files_snapshot().handles.is_empty());
        machine.mark_gprs_known(1 << 8);
        machine.invalidate_gpr(9, 0x1234); // Not an NtOpenFile input.
        kernel.call(&mut machine, 0x2200).unwrap();
        let handle = machine.memory.load_u32(GuestAddr(0x1000)).unwrap();
        for (i, value) in [handle, 0, 0, 0, 0x1010, 0x1300, 8, 0].iter().enumerate() {
            machine.ctx.gpr[3 + i] = u64::from(*value);
        }
        machine.mark_gprs_known(0xff << 3);
        machine.invalidate_gpr(10, 0x5678);
        assert!(kernel.call(&mut machine, 0x2210).is_err());
        assert_eq!(kernel.content_files_snapshot().handles[0].position, 0);
        machine.mark_gprs_known(1 << 10);
        kernel.call(&mut machine, 0x2210).unwrap();
        assert_eq!(kernel.calls.last().unwrap().arguments.len(), 8);
        assert_eq!(
            machine.memory.read::<8>(GuestAddr(0x1300), 1).unwrap(),
            *b"original"
        );
        machine.ctx.gpr[3] = u64::from(handle);
        kernel.call(&mut machine, 0x2220).unwrap();
        assert!(kernel.content_files_snapshot().handles.is_empty());
        machine.ctx.gpr[3] = u64::from(handle);
        kernel.call(&mut machine, 0x2220).unwrap();
        assert_eq!(machine.ctx.gpr[3], 0xc000_0008);
        assert!(kernel.named_objects_snapshot().handles.is_empty());
        for (i, value) in [0x1000_u32, 0x100001, 0x1020, 0x1010, 0, 0x80, 1, 1]
            .iter()
            .enumerate()
        {
            machine.ctx.gpr[3 + i] = u64::from(*value);
        }
        machine.mark_gprs_known(0xff << 3);
        machine.ctx.gpr[1] = 0x1800;
        machine.memory.store_u32(GuestAddr(0x1854), 0x60).unwrap();
        machine.invalidate_gpr(1, 0x8765);
        assert!(kernel.call(&mut machine, 0x2230).is_err());
        assert_eq!(kernel.calls.last().unwrap().arguments[8], None);
        machine.mark_gprs_known(1 << 1);
        kernel.call(&mut machine, 0x2230).unwrap();
        assert_eq!(kernel.calls.last().unwrap().arguments.len(), 9);
        assert_eq!(kernel.calls.last().unwrap().arguments[8], Some(0x60));
        // Close before dropping the Windows temporary fixture.
        let handle = machine.memory.load_u32(GuestAddr(0x1000)).unwrap();
        machine.ctx.gpr[3] = u64::from(handle);
        kernel.call(&mut machine, 0x2220).unwrap();
    }

    pub(crate) fn fixture() -> (Machine, NativeKernel) {
        let mut header = vec![0; 128];
        for (offset, word) in [
            (0, u32::from_be_bytes(*b"XEX2")),
            (20, 4),
            (24, 0x100),
            (28, 9),
            (32, 0x201),
            (36, 42),
            (40, 0x302),
            (44, 64),
            (48, 0x30000),
            (52, 0x2200),
        ] {
            header[offset..offset + 4].copy_from_slice(&word.to_be_bytes());
        }
        let mut machine = Machine::default();
        machine.memory.map(GuestAddr(0x1000), header).unwrap();
        let kernel = NativeKernel {
            imports: BTreeMap::from([
                (0x2000, ("xboxkrnl.exe".into(), 299)),
                (0x2010, ("xboxkrnl.exe".into(), 204)),
                (0x2020, ("xboxkrnl.exe".into(), 302)),
                (0x2030, ("xboxkrnl.exe".into(), 404)),
                (0x2040, ("xboxkrnl.exe".into(), 132)),
                (0x2050, ("xboxkrnl.exe".into(), 300)),
            ]),
            header_address: 0x1000,
            header_size: 128,
            virtual_memory: Default::default(),
            tls: tls::NativeTls::new(64, 0x4000, 0x5000).unwrap(),
            named_objects: named_objects::NativeNamedObjects::new(0x4000),
            content_files: content_files::NativeContentFiles::default(),
            content_device: None,
            system_telemetry: None,
            title_address: None,
            timebase: timebase::NativeTimebase::default(),
            tick_count: None,
            delays: delay_wait::NativeDelays::default(),
            alertable_delays: alertable_delay::NativeAlertableDelays::default(),
            critical_sections: critical_wait::NativeCriticalSections::default(),
            thread_objects: thread_objects::NativeThreadObjects::new(0x4000, 0x9000),
            thread_runtime: thread_runtime::NativeThreadRuntime::new(vec![0; 8], 64, 262144),
            calls: Vec::new(),
            launch_network: None,
            notifications: None,
            title_users: None,
            wait_notification_generation: 0,
        };
        (machine, kernel)
    }
    #[cfg(windows)]
    #[test]
    fn native_nt_status_to_dos_error_consumes_only_the_known_status_word() {
        const TARGET: u32 = 0x2244;
        for (raw, expected) in [
            (0_u64, 0_u64),
            (0xc000_00bb, 50),
            (0xffff_ffff_c000_00bb, 50),
            (0x1234_5678_c000_00bb, 50),
        ] {
            let (mut machine, mut kernel) = fixture();
            kernel.imports.insert(TARGET, ("xboxkrnl.exe".into(), 309));
            machine.ctx.gpr[3] = raw;
            machine.mark_gprs_known(1 << 3);
            for register in 4..32 {
                machine.ctx.gpr[register] = 0x1122_3344_0000_0000 | register as u64;
                machine.invalidate_gpr(register, 0x9000 + register as u32 * 4);
            }
            let registers = machine.ctx.gpr;
            let memory = machine.memory.read::<128>(GuestAddr(0x1000), 4).unwrap();
            let control = (
                machine.ctx.lr,
                machine.ctx.ctr,
                machine.ctx.cr,
                machine.ctx.xer,
            );
            kernel.call(&mut machine, TARGET).unwrap();
            assert_eq!(machine.ctx.gpr[3], expected);
            assert!(machine.gpr_known(3));
            assert_eq!(&machine.ctx.gpr[4..], &registers[4..]);
            for register in 4..32 {
                assert_eq!(
                    machine.gpr_unknown_origin(register),
                    Some(0x9000 + register as u32 * 4)
                );
            }
            assert_eq!(
                machine.memory.read::<128>(GuestAddr(0x1000), 4).unwrap(),
                memory
            );
            assert_eq!(
                (
                    machine.ctx.lr,
                    machine.ctx.ctr,
                    machine.ctx.cr,
                    machine.ctx.xer
                ),
                control
            );
            let call = kernel.calls.last().unwrap();
            assert_eq!(call.arguments, [Some(raw as u32)]);
            assert_eq!(call.result, Some(expected));
            assert!(call.completed);
            assert!(call.outputs.is_empty());
        }

        let (mut machine, mut kernel) = fixture();
        kernel.imports.insert(TARGET, ("xboxkrnl.exe".into(), 309));
        machine.ctx.gpr[3] = 0xc000_00bb;
        machine.invalidate_gpr(3, 0x9876);
        let registers = machine.ctx.gpr;
        let memory = machine.memory.read::<128>(GuestAddr(0x1000), 4).unwrap();
        assert!(matches!(
            kernel.call(&mut machine, TARGET),
            Err(Fault::UnknownGpr {
                register: 3,
                provenance_pc: 0x9876
            })
        ));
        assert_eq!(machine.ctx.gpr, registers);
        assert_eq!(
            machine.memory.read::<128>(GuestAddr(0x1000), 4).unwrap(),
            memory
        );
        assert_eq!(machine.gpr_unknown_origin(3), Some(0x9876));
        let call = kernel.calls.last().unwrap();
        assert_eq!(call.arguments, [None]);
        assert_eq!(call.result, None);
        assert!(!call.completed);
        assert!(call.outputs.is_empty());
    }

    #[test]
    fn native_timebase_hook_records_real_reads_without_changing_machine_state() {
        let (mut machine, mut kernel) = fixture();
        for register in 0..32 {
            machine.ctx.gpr[register] = 0x1122_3344_5566_0000 | register as u64;
            machine.invalidate_gpr(register, 0x9000 + 4 * register as u32);
            machine.ctx.fpr[register] = register as f64 + 0.5;
        }
        machine.ctx.vr = [[0xa5; 16]; 128];
        machine.ctx.lr = 0x1234;
        machine.ctx.ctr = 0x5678;
        machine.ctx.cr = 0x2468;
        machine.ctx.cr_unknown_mask = 0x1000;
        machine.ctx.xer = 0xe000_0000;
        machine.ctx.fpscr = 0x246;
        machine.ctx.fpscr_unknown_mask = 0x100;
        machine.ctx.fpr_integer_mask = 0x5555_5555;
        machine.last_pc = Some(0x8000);
        machine.calls.push(0x8004);
        let context = format!("{:?}", machine.ctx);
        let memory = machine.memory.read::<128>(GuestAddr(0x1000), 4).unwrap();
        let control = (
            machine.call_budget,
            machine.instruction_budget,
            machine.native_block_budget,
            machine.exclusive_single_thread,
        );
        let first = kernel.read_timebase(&mut machine, 0x8237_0408).unwrap();
        let second = kernel.read_timebase(&mut machine, 0x8237_0414).unwrap();
        let snapshot = kernel.timebase_snapshot();
        assert_eq!(snapshot.reads.len(), 2);
        assert_eq!(snapshot.source, "std::time::Instant");
        assert_eq!(snapshot.epoch_origin, "native_kernel_creation");
        assert_eq!(snapshot.frequency_hz, 49_875_000);
        assert!(first <= second);
        assert!(snapshot.reads[0].elapsed_nanoseconds <= snapshot.reads[1].elapsed_nanoseconds);
        for (receipt, (pc, ticks)) in snapshot
            .reads
            .iter()
            .zip([(0x8237_0408, first), (0x8237_0414, second)])
        {
            assert_eq!(receipt.pc, pc);
            assert_eq!(receipt.ticks, ticks);
            assert_eq!(
                u128::from(ticks),
                receipt.elapsed_nanoseconds * 49_875_000 / 1_000_000_000
            );
        }
        assert_eq!(format!("{:?}", machine.ctx), context);
        assert_eq!(
            machine.memory.read::<128>(GuestAddr(0x1000), 4).unwrap(),
            memory
        );
        assert_eq!(machine.last_pc, Some(0x8000));
        assert_eq!(machine.calls, [0x8004]);
        assert!(machine.reconstructed_blocks.is_empty());
        assert!(kernel.calls.is_empty());
        assert_eq!(
            (
                machine.call_budget,
                machine.instruction_budget,
                machine.native_block_budget,
                machine.exclusive_single_thread,
            ),
            control
        );
        for register in 0..32 {
            assert_eq!(
                machine.gpr_unknown_origin(register),
                Some(0x9000 + 4 * register as u32)
            );
        }
    }

    #[test]
    fn current_thread_duplicate_service_guards_consumed_inputs_and_records_real_handle() {
        let (mut machine, mut kernel) = fixture();
        kernel.imports.insert(0x20c0, ("xboxkrnl.exe".into(), 218));
        machine.exclusive_single_thread = true;
        machine.ctx.gpr[13] = 0x6000;
        machine
            .memory
            .map(GuestAddr(0x6100), 0x4000_u32.to_be_bytes().to_vec())
            .unwrap();
        machine.memory.map(GuestAddr(0x6150), vec![0; 4]).unwrap();
        machine.memory.map(GuestAddr(0x4073), vec![1]).unwrap();
        machine
            .memory
            .map(GuestAddr(0x3000), vec![0xa5; 8])
            .unwrap();
        machine.ctx.gpr[3] = 0xffff_ffff_ffff_fffe;
        machine.ctx.gpr[4] = 0x3000;
        machine.ctx.gpr[5] = 2;
        for register in [3, 4, 5, 13] {
            machine.invalidate_gpr(register, 0x9870);
            assert!(kernel.call(&mut machine, 0x20c0).is_err());
            assert!(!kernel.calls.last().unwrap().completed);
            assert!(kernel.named_objects_snapshot().handles.is_empty());
            assert_eq!(
                machine.memory.load_u32(GuestAddr(0x3000)).unwrap(),
                0xa5a5_a5a5
            );
            machine.mark_gprs_known(1 << register);
        }
        machine.invalidate_gpr(6, 0x9874);
        machine.invalidate_gpr(7, 0x9874);
        kernel.call(&mut machine, 0x20c0).unwrap();
        let call = kernel.calls.last().unwrap();
        assert!(call.completed);
        assert_eq!(
            call.arguments,
            [Some(0xffff_fffe), Some(0x3000), Some(2), None, None]
        );
        assert_eq!(call.result, Some(0));
        assert_eq!(machine.ctx.gpr[3], 0);
        assert_eq!(
            machine.memory.load_u32(GuestAddr(0x3000)).unwrap(),
            0x4000_0000
        );
        assert_eq!(
            machine.memory.load_u32(GuestAddr(0x3004)).unwrap(),
            0xa5a5_a5a5
        );
        let snapshot = kernel.named_objects_snapshot();
        assert_eq!(snapshot.handles[0].object_id, snapshot.objects[0].id);
        assert_eq!(
            snapshot.objects[0].state,
            named_objects::ObjectState::Thread { address: 0x4000 }
        );
    }
    #[test]
    fn memory_statistics_service_requires_only_known_output_and_records_real_result() {
        let (mut machine, mut kernel) = fixture();
        kernel.imports.insert(0x2090, ("xboxkrnl.exe".into(), 198));
        machine
            .memory
            .map(GuestAddr(0x3000), vec![0xa5; 104])
            .unwrap();
        machine.memory.store_u32(GuestAddr(0x3000), 104).unwrap();
        machine.ctx.gpr[3] = 0x3000;
        machine.invalidate_gpr(3, 0x1234);
        let before = machine.memory.read::<104>(GuestAddr(0x3000), 4).unwrap();
        assert_eq!(
            kernel.call(&mut machine, 0x2090),
            Err(Fault::UnknownGpr {
                register: 3,
                provenance_pc: 0x1234
            })
        );
        assert_eq!(
            machine.memory.read::<104>(GuestAddr(0x3000), 4).unwrap(),
            before
        );
        machine.mark_gprs_known(1 << 3);
        for register in 4..8 {
            machine.invalidate_gpr(register, 0x5678);
        }
        kernel.call(&mut machine, 0x2090).unwrap();
        assert_eq!(machine.ctx.gpr[3], 0);
        let call = kernel.calls.last().unwrap();
        assert_eq!(call.arguments, [Some(0x3000), None, None, None, None]);
        assert_eq!(call.result, Some(0));
        assert!(call.completed);
        assert_eq!(
            machine.memory.load_u32(GuestAddr(0x300c)).unwrap(),
            131072 - 2
        );
    }
    #[test]
    fn physical_service_requires_all_six_known_inputs_before_allocating() {
        for unknown in 3..=8 {
            let (mut machine, mut kernel) = fixture();
            kernel.imports.insert(0x20a0, ("xboxkrnl.exe".into(), 186));
            let arguments = [0, 65536, 0x2000_0404, 0, u32::MAX, 0];
            for (i, value) in arguments.into_iter().enumerate() {
                machine.ctx.gpr[3 + i] = u64::from(value);
            }
            machine.invalidate_gpr(unknown, 0x3456);
            let before = machine.ctx.clone();
            assert_eq!(
                kernel.call(&mut machine, 0x20a0),
                Err(Fault::UnknownGpr {
                    register: unknown,
                    provenance_pc: 0x3456
                })
            );
            assert_eq!(machine.ctx.gpr, before.gpr);
            assert!(
                machine
                    .memory
                    .range_is_unmapped(GuestAddr(0xa000_0000), 65536)
            );
            assert!(
                kernel
                    .virtual_memory
                    .physical_allocation_snapshot(0xa000_0000)
                    .is_none()
            );
            let call = kernel.calls.last().unwrap();
            assert_eq!(call.arguments.len(), 6);
            assert_eq!(call.arguments[unknown - 3], None);
            assert!(!call.completed);
            assert_eq!(call.result, None);
            assert!(call.outputs.is_empty());
        }
    }
    #[test]
    fn physical_service_records_pointer_width_owned_free_and_reuse_identity() {
        let (mut machine, mut kernel) = fixture();
        kernel.imports.insert(0x20a0, ("xboxkrnl.exe".into(), 186));
        kernel.imports.insert(0x20b0, ("xboxkrnl.exe".into(), 189));
        let inputs = [0, 65536, 0x2000_0404, 0, u32::MAX, 0];
        for (i, value) in inputs.into_iter().enumerate() {
            machine.ctx.gpr[3 + i] = u64::from(value);
        }
        kernel.call(&mut machine, 0x20a0).unwrap();
        let pointer = 0xffff_ffff_a000_0000;
        assert_eq!(machine.ctx.gpr[3], pointer);
        assert!(machine.gpr_known(3));
        // The original wrapper immediately records this returned pointer.
        machine.record_result(pointer).unwrap();
        assert_eq!(machine.ctx.cr >> 28, 8);
        let allocation = kernel
            .virtual_memory
            .physical_allocation_snapshot(pointer as u32)
            .unwrap();
        let call = kernel.calls.last().unwrap();
        assert_eq!(call.arguments, inputs.map(Some));
        assert_eq!(call.result, Some(pointer));
        assert!(call.completed);
        assert!(
            matches!(&call.outputs[..], [ServiceOutput::PhysicalAllocated { allocation: observed }] if *observed == allocation)
        );
        machine
            .memory
            .store_u32(GuestAddr(pointer as u32), 0x1234_5678)
            .unwrap();
        machine.ctx.gpr[3] = 0;
        machine.ctx.gpr[4] = pointer;
        for register in 5..=8 {
            machine.invalidate_gpr(register, 0x4567);
        }
        kernel.call(&mut machine, 0x20b0).unwrap();
        let call = kernel.calls.last().unwrap();
        assert_eq!(
            call.arguments,
            [Some(0), Some(pointer as u32), None, None, None]
        );
        assert_eq!(call.result, None);
        assert!(call.completed);
        assert!(
            matches!(&call.outputs[..], [ServiceOutput::PhysicalFreed { allocation: observed }] if *observed == allocation)
        );
        assert!(
            machine
                .memory
                .range_is_unmapped(GuestAddr(pointer as u32), 65536)
        );
        assert!(
            kernel
                .virtual_memory
                .physical_allocation_snapshot(pointer as u32)
                .is_none()
        );
        for (i, value) in inputs.into_iter().enumerate() {
            machine.ctx.gpr[3 + i] = u64::from(value);
        }
        machine.mark_gprs_known(0b11_1111 << 3);
        kernel.call(&mut machine, 0x20a0).unwrap();
        let reused = kernel
            .virtual_memory
            .physical_allocation_snapshot(pointer as u32)
            .unwrap();
        assert_eq!(reused.id, allocation.id + 1);
        assert_eq!(reused.cpu_base, allocation.cpu_base);
        assert_eq!(
            machine.memory.load_u32(GuestAddr(pointer as u32)).unwrap(),
            0
        );
    }
    #[test]
    fn failed_physical_free_preserves_mapping_and_does_not_publish_receipt() {
        let (mut machine, mut kernel) = fixture();
        kernel.imports.insert(0x20a0, ("xboxkrnl.exe".into(), 186));
        kernel.imports.insert(0x20b0, ("xboxkrnl.exe".into(), 189));
        for (i, value) in [0, 65536, 0x2000_0404, 0, u32::MAX, 0]
            .into_iter()
            .enumerate()
        {
            machine.ctx.gpr[3 + i] = u64::from(value);
        }
        kernel.call(&mut machine, 0x20a0).unwrap();
        machine
            .memory
            .store_u32(GuestAddr(0xa000_0000), 0x1234_5678)
            .unwrap();
        let allocation = kernel
            .virtual_memory
            .physical_allocation_snapshot(0xa000_0000);
        for (kind, pointer) in [(1, 0xa000_0000), (0, 0xa000_0004), (0, 0x1000)] {
            machine.ctx.gpr[3] = kind;
            machine.ctx.gpr[4] = pointer;
            assert_eq!(
                kernel.call(&mut machine, 0x20b0),
                Err(Fault::ServiceUnavailable { target: 0x20b0 })
            );
            assert_eq!(
                kernel
                    .virtual_memory
                    .physical_allocation_snapshot(0xa000_0000),
                allocation
            );
            assert_eq!(
                machine.memory.load_u32(GuestAddr(0xa000_0000)).unwrap(),
                0x1234_5678
            );
            let call = kernel.calls.last().unwrap();
            assert!(!call.completed);
            assert_eq!(call.result, None);
            assert!(call.outputs.is_empty());
        }
    }
    #[test]
    fn native_header_lookup_distinguishes_values_pointers_offsets_and_absence() {
        let (mut machine, mut kernel) = fixture();
        for (key, expected) in [(0x100, 9), (0x201, 0x1024), (0x302, 0x1040), (0x404, 0)] {
            machine.ctx.gpr[3] = 0x1000;
            machine.ctx.gpr[4] = key;
            kernel.call(&mut machine, 0x2000).unwrap();
            assert_eq!(machine.ctx.gpr[3], expected);
        }
        assert_eq!(kernel.calls.len(), 4);
        assert_eq!(kernel.calls[3].result, Some(0));
    }
    #[test]
    fn missing_services_and_corrupt_headers_do_not_succeed() {
        let (mut machine, mut kernel) = fixture();
        machine.ctx.gpr[3] = 0x1234;
        assert!(kernel.call(&mut machine, 0x2010).is_err());
        assert_eq!(machine.ctx.gpr[3], 0x1234);
        assert_eq!(kernel.calls[0].result, None);
        assert!(!kernel.calls[0].completed);
        machine.ctx.gpr[3] = 0x1000;
        machine.ctx.gpr[4] = 0x302;
        machine.memory.store_u32(GuestAddr(0x102c), 124).unwrap();
        assert!(kernel.call(&mut machine, 0x2000).is_err());
        assert_eq!(machine.ctx.gpr[3], 0x1000);
    }
    #[test]
    fn void_initialization_completes_without_overwriting_the_argument_register() {
        let (mut machine, mut kernel) = fixture();
        machine
            .memory
            .map(GuestAddr(0x3000), vec![0x5a; 28])
            .unwrap();
        machine.ctx.gpr[3] = 0x3000;
        kernel.call(&mut machine, 0x2020).unwrap();
        assert_eq!(machine.ctx.gpr[3], 0x3000);
        assert_eq!(
            machine.memory.load_u32(GuestAddr(0x3010)).unwrap(),
            u32::MAX
        );
        assert!(kernel.calls[0].completed);
        assert_eq!(kernel.calls[0].result, None);
    }
    #[test]
    fn privileges_come_from_the_original_header_and_reject_unknown_indices() {
        let (mut machine, mut kernel) = fixture();
        for (index, expected) in [(9, 1), (10, 0), (13, 1), (31, 0)] {
            machine.ctx.gpr[3] = index;
            kernel.call(&mut machine, 0x2030).unwrap();
            assert_eq!(machine.ctx.gpr[3], expected);
        }
        machine.memory.store_u32(GuestAddr(0x1034), 0x400).unwrap();
        machine.ctx.gpr[3] = 10;
        kernel.call(&mut machine, 0x2030).unwrap();
        assert_eq!(machine.ctx.gpr[3], 1);
        machine.ctx.gpr[3] = 32;
        assert!(kernel.call(&mut machine, 0x2030).is_err());
        assert_eq!(machine.ctx.gpr[3], 32);
        assert!(!kernel.calls.last().unwrap().completed);
    }

    #[test]
    fn system_time_records_output_without_a_fabricated_return_value() {
        let (mut machine, mut kernel) = fixture();
        machine.memory.map(GuestAddr(0x3000), vec![0; 8]).unwrap();
        machine.ctx.gpr[3] = 0x3000;
        kernel.call(&mut machine, 0x2040).unwrap();
        assert_eq!(machine.ctx.gpr[3], 0x3000);
        let call = &kernel.calls[0];
        assert!(call.completed);
        assert_eq!(call.result, None);
        let [ServiceOutput::GuestU64 { address, value }] = call.outputs.as_slice() else {
            panic!("missing exact service output");
        };
        assert_eq!(*address, 0x3000);
        assert_eq!(
            machine.memory.load_u64(GuestAddr(*address)).unwrap(),
            *value
        );
        machine.ctx.gpr[3] = 0x3008;
        assert!(kernel.call(&mut machine, 0x2040).is_err());
        assert!(!kernel.calls[1].completed);
        assert!(kernel.calls[1].outputs.is_empty());
    }

    #[test]
    fn native_video_dispatch_rejects_unverified_calls_without_output_or_success() {
        for case in 0..9 {
            let (mut machine, mut kernel) = fixture();
            let mut target = video::XAM_GET_VIDEO_MODE_TARGET;
            let mut library = "xam.xex";
            let mut ordinal = 977;
            machine.exclusive_single_thread = true;
            machine.last_pc = Some(0x829f_e6ac);
            machine.ctx.gpr[3] = 0x3000;
            machine
                .memory
                .map(GuestAddr(0x3000), vec![0xa5; 48])
                .unwrap();
            machine
                .memory
                .map(
                    GuestAddr(0x829f_e6ac),
                    0x4830_9a31_u32.to_be_bytes().to_vec(),
                )
                .unwrap();
            match case {
                0 => library = "xboxkrnl.exe",
                1 => ordinal = 976,
                2 => target += 16,
                3 => machine.last_pc = Some(0x829f_e6a8),
                4 => machine
                    .memory
                    .store_u32(GuestAddr(0x829f_e6ac), 0x6000_0000)
                    .unwrap(),
                5 => machine.invalidate_gpr(3, 0x1234),
                6 => machine.exclusive_single_thread = false,
                7 => machine.ctx.gpr[3] = 0x3004, // Entire output must fit.
                8 => machine.ctx.gpr[3] = 0x1_0000_3000,
                _ => unreachable!(),
            }
            kernel.imports.insert(target, (library.to_owned(), ordinal));
            let registers = machine.ctx.gpr;
            let origins: Vec<_> = (0..32).map(|i| machine.gpr_unknown_origin(i)).collect();
            let before: Vec<_> = machine
                .memory
                .regions()
                .map(|(a, b)| (a, b.to_vec()))
                .collect();
            assert!(kernel.call(&mut machine, target).is_err(), "case {case}");
            assert_eq!(machine.ctx.gpr, registers);
            assert_eq!(
                (0..32)
                    .map(|i| machine.gpr_unknown_origin(i))
                    .collect::<Vec<_>>(),
                origins
            );
            assert_eq!(
                machine
                    .memory
                    .regions()
                    .map(|(a, b)| (a, b.to_vec()))
                    .collect::<Vec<_>>(),
                before
            );
            assert_eq!(kernel.calls.len(), 1);
            assert!(!kernel.calls[0].completed);
            assert_eq!(kernel.calls[0].result, None);
            assert!(kernel.calls[0].outputs.is_empty());
            if library == "xam.xex" && ordinal == 977 {
                assert_eq!(
                    kernel.calls[0].arguments,
                    [machine.gpr_known(3).then_some(registers[3] as u32)]
                );
            }
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires an actual primary Windows desktop matching NativeWideProgressiveDesktopV1"]
    fn native_video_dispatch_records_real_desktop_and_void_provenance() {
        let (mut machine, mut kernel) = fixture();
        let target = video::XAM_GET_VIDEO_MODE_TARGET;
        kernel.imports.insert(target, ("xam.xex".to_owned(), 977));
        machine.exclusive_single_thread = true;
        machine.last_pc = Some(0x829f_e6ac);
        machine.ctx.gpr[3] = 0x3008;
        for register in 4..8 {
            machine.invalidate_gpr(register, 0x1234);
        }
        machine
            .memory
            .map(GuestAddr(0x3000), vec![0xa5; 64])
            .unwrap();
        machine
            .memory
            .map(
                GuestAddr(0x829f_e6ac),
                0x4830_9a31_u32.to_be_bytes().to_vec(),
            )
            .unwrap();
        let registers = machine.ctx.gpr;
        kernel.call(&mut machine, target).unwrap();
        let call = &kernel.calls[0];
        assert!(call.completed);
        assert_eq!(call.arguments, [Some(0x3008)]);
        assert_eq!(call.result, None);
        assert_eq!(machine.ctx.gpr, registers);
        assert_eq!(machine.gpr_unknown_origin(3), Some(0x829f_e6ac));
        for register in 4..8 {
            assert_eq!(machine.gpr_unknown_origin(register), Some(0x1234));
        }
        let [ServiceOutput::NativeVideoMode { receipt }] = call.outputs.as_slice() else {
            panic!("missing actual display receipt");
        };
        assert_eq!(receipt.output_address, 0x3008);
        assert_eq!(receipt.caller_pc, 0x829f_e6ac);
        assert_eq!(
            receipt.profile,
            video::VideoProfile::NativeWideProgressiveDesktopV1
        );
        assert!(receipt.video_standard_is_native_unspecified);
        assert_eq!(
            receipt.output_words,
            [
                receipt.width,
                receipt.height,
                0,
                1,
                1,
                (receipt.reported_refresh_hz as f32).to_bits(),
                0,
                0,
                0,
                0,
                0,
                0
            ]
        );
        let expected: Vec<_> = receipt
            .output_words
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect();
        assert_eq!(
            machine
                .memory
                .read::<48>(GuestAddr(0x3008), 4)
                .unwrap()
                .as_slice(),
            expected
        );
        assert_eq!(
            machine.memory.read::<8>(GuestAddr(0x3000), 4).unwrap(),
            [0xa5; 8]
        );
        assert_eq!(
            machine.memory.read::<8>(GuestAddr(0x3038), 4).unwrap(),
            [0xa5; 8]
        );
        assert_eq!(
            serde_json::to_value(&call.outputs).unwrap()[0]["kind"],
            "NativeVideoMode"
        );
    }

    #[test]
    fn counted_ansi_service_is_void_and_requires_only_its_two_inputs() {
        let (mut machine, mut kernel) = fixture();
        machine.memory.map(GuestAddr(0x3000), vec![0; 8]).unwrap();
        machine
            .memory
            .map(GuestAddr(0x4000), b"Name\0".to_vec())
            .unwrap();
        machine.ctx.gpr[3] = 0x3000;
        machine.ctx.gpr[4] = 0x4000;
        machine.invalidate_gpr(5, 0x9000);
        kernel.call(&mut machine, 0x2050).unwrap();
        assert_eq!(machine.ctx.gpr[3], 0x3000);
        assert_eq!(kernel.calls[0].result, None);
        assert!(kernel.calls[0].completed);
        assert!(!machine.gpr_known(5));
        assert_eq!(
            machine.memory.read::<8>(GuestAddr(0x3000), 4).unwrap(),
            [0, 4, 0, 5, 0, 0, 0x40, 0]
        );
        machine.invalidate_gpr(4, 0x9004);
        assert!(matches!(
            kernel.call(&mut machine, 0x2050),
            Err(Fault::UnknownGpr {
                register: 4,
                provenance_pc: 0x9004
            })
        ));
        assert!(!kernel.calls[1].completed);
    }

    #[test]
    fn named_services_dispatch_real_count_transitions_and_reject_unknown_inputs() {
        let (mut machine, mut kernel) = fixture();
        machine.exclusive_single_thread = true;
        machine
            .memory
            .map(GuestAddr(0x3000), vec![0xa5; 8])
            .unwrap();
        machine
            .memory
            .map(GuestAddr(0x6100), 0x4000_u32.to_be_bytes().to_vec())
            .unwrap();
        machine.memory.map(GuestAddr(0x6150), vec![0; 4]).unwrap();
        machine.memory.map(GuestAddr(0x4073), vec![1]).unwrap();
        machine.ctx.gpr[13] = 0x6000;
        for (target, ordinal) in [(0x2060, 213), (0x2070, 243), (0x2080, 253), (0x2090, 207)] {
            kernel
                .imports
                .insert(target, ("xboxkrnl.exe".into(), ordinal));
        }
        machine.ctx.gpr[3..7].copy_from_slice(&[0x3000, 0, 0, 10]);
        machine.invalidate_gpr(6, 0x9000);
        assert!(kernel.call(&mut machine, 0x2060).is_err());
        assert!(kernel.named_objects_snapshot().objects.is_empty());
        assert_eq!(
            machine.memory.load_u32(GuestAddr(0x3000)).unwrap(),
            0xa5a5_a5a5
        );
        assert!(!kernel.calls[0].completed);
        machine.mark_gprs_known(1 << 6);
        machine.invalidate_gpr(7, 0x9004);
        kernel.call(&mut machine, 0x2060).unwrap();
        let handle = machine.memory.load_u32(GuestAddr(0x3000)).unwrap();
        assert_eq!(kernel.calls[1].result, Some(0));
        machine.ctx.gpr[3..6].copy_from_slice(&[u64::from(handle), 3, 0x3004]);
        machine.invalidate_gpr(6, 0x9008);
        kernel.call(&mut machine, 0x2070).unwrap();
        assert_eq!(machine.memory.load_u32(GuestAddr(0x3004)).unwrap(), 0);
        assert!(!machine.gpr_known(6));
        machine.ctx.gpr[3..7].copy_from_slice(&[u64::from(handle), 1, 0, 0]);
        machine.mark_gprs_known(1 << 6);
        kernel.call(&mut machine, 0x2080).unwrap();
        assert_eq!(
            kernel.named_objects_snapshot().objects[0].state,
            named_objects::ObjectState::Semaphore {
                count: 2,
                maximum: 10
            }
        );
        machine.ctx.gpr[3] = u64::from(handle);
        kernel.call(&mut machine, 0x2090).unwrap();
        let state = kernel.named_objects_snapshot();
        assert!(state.objects.is_empty() && state.handles.is_empty());
        assert_eq!(
            state
                .transitions
                .iter()
                .map(|t| t.operation)
                .collect::<Vec<_>>(),
            ["create", "release", "acquire", "close"]
        );
        assert!(state.transitions[3].destroyed);
        assert!(!machine.gpr_known(7));
        // The closed handle plus a previous-count output has unverified console
        // failure effects. It must stop, without a fabricated completed result.
        machine
            .memory
            .store_u32(GuestAddr(0x3004), 0xa5a5_a5a5)
            .unwrap();
        machine.ctx.gpr[3..6].copy_from_slice(&[u64::from(handle), 1, 0x3004]);
        assert_eq!(
            kernel.call(&mut machine, 0x2070),
            Err(Fault::ServiceUnavailable { target: 0x2070 })
        );
        assert_eq!(kernel.named_objects_snapshot(), state);
        assert_eq!(
            machine.memory.load_u32(GuestAddr(0x3004)).unwrap(),
            0xa5a5_a5a5
        );
        let failed = kernel.calls.last().unwrap();
        assert!(!failed.completed);
        assert_eq!(failed.result, None);
        assert_eq!(machine.ctx.gpr[3], u64::from(handle));
    }

    #[test]
    fn timer_creation_routes_three_inputs_without_inventing_timer_progress() {
        let (mut machine, mut kernel) = fixture();
        machine.exclusive_single_thread = true;
        machine
            .memory
            .map(GuestAddr(0x3000), vec![0xa5; 8])
            .unwrap();
        kernel.imports.insert(0x2060, ("xboxkrnl.exe".into(), 215));
        machine.ctx.gpr[3..6].copy_from_slice(&[0x3000, 0, 0]);
        machine.invalidate_gpr(5, 0x9000);
        assert!(kernel.call(&mut machine, 0x2060).is_err());
        assert!(kernel.named_objects_snapshot().objects.is_empty());
        assert_eq!(
            machine.memory.load_u32(GuestAddr(0x3000)).unwrap(),
            0xa5a5_a5a5
        );
        machine.mark_gprs_known(1 << 5);
        for register in [6, 7, 13] {
            machine.invalidate_gpr(register, 0x9004);
        }
        kernel.call(&mut machine, 0x2060).unwrap();
        assert_eq!(kernel.calls[1].result, Some(0));
        assert_eq!(kernel.calls[1].arguments[3..], [None, None]);
        let snapshot = kernel.named_objects_snapshot();
        assert_eq!(
            snapshot.objects[0].state,
            named_objects::ObjectState::Timer {
                manual_reset: true,
                signaled: false,
                armed: false,
            }
        );
        assert_eq!(
            snapshot.handles[0].handle,
            machine.memory.load_u32(GuestAddr(0x3000)).unwrap()
        );
        for register in [6, 7, 13] {
            assert_eq!(machine.gpr_unknown_origin(register), Some(0x9004));
        }
    }

    #[test]
    fn event_creation_routes_four_inputs_without_concretizing_other_registers() {
        let (mut machine, mut kernel) = fixture();
        machine.exclusive_single_thread = true;
        machine
            .memory
            .map(GuestAddr(0x3000), vec![0xa5; 8])
            .unwrap();
        kernel.imports.insert(0x2060, ("xboxkrnl.exe".into(), 209));
        machine.ctx.gpr[3..7].copy_from_slice(&[0x3000, 0, 1, 0]);
        machine.invalidate_gpr(6, 0x9000);
        assert!(kernel.call(&mut machine, 0x2060).is_err());
        assert!(kernel.named_objects_snapshot().objects.is_empty());
        assert_eq!(
            machine.memory.load_u32(GuestAddr(0x3000)).unwrap(),
            0xa5a5_a5a5
        );
        assert!(!kernel.calls[0].completed);
        machine.mark_gprs_known(1 << 6);
        machine.invalidate_gpr(7, 0x9004);
        machine.invalidate_gpr(13, 0x9008);
        kernel.call(&mut machine, 0x2060).unwrap();
        assert_eq!(kernel.calls[1].result, Some(0));
        assert_eq!(kernel.calls[1].arguments[4], None);
        let snapshot = kernel.named_objects_snapshot();
        assert_eq!(
            snapshot.objects[0].state,
            named_objects::ObjectState::Event {
                manual_reset: false,
                signaled: false,
            }
        );
        assert_eq!(
            snapshot.handles[0].handle,
            machine.memory.load_u32(GuestAddr(0x3000)).unwrap()
        );
        assert!(!machine.gpr_known(7) && !machine.gpr_known(13));
    }

    #[test]
    fn unknown_service_inputs_fault_before_mutation_and_remain_unknown_in_evidence() {
        let (mut machine, mut kernel) = fixture();
        machine
            .memory
            .map(GuestAddr(0x3000), vec![0x5a; 28])
            .unwrap();
        machine.ctx.gpr[3] = 0x3000;
        machine.invalidate_gpr(3, 0x9000);
        assert!(matches!(
            kernel.call(&mut machine, 0x2020),
            Err(Fault::UnknownGpr {
                register: 3,
                provenance_pc: 0x9000
            })
        ));
        assert_eq!(
            machine.memory.read::<28>(GuestAddr(0x3000), 4).unwrap(),
            [0x5a; 28]
        );
        assert_eq!(kernel.calls[0].arguments[0], None);
        assert!(!kernel.calls[0].completed);
        assert!(!machine.gpr_known(3));

        // A service must not require or concretize unrelated volatile values.
        machine.mark_gprs_known(1 << 3);
        machine.invalidate_gpr(4, 0x9004);
        machine.invalidate_gpr(9, 0x9008);
        kernel.call(&mut machine, 0x2020).unwrap();
        assert!(kernel.calls[1].completed);
        assert_eq!(kernel.calls[1].arguments[1], None);
        assert!(!machine.gpr_known(4));
        assert!(!machine.gpr_known(9));
        assert_eq!(machine.ctx.gpr[3], 0x3000);
    }

    #[test]
    fn services_check_implicit_thread_input_and_mark_only_actual_results_known() {
        let (mut machine, mut kernel) = fixture();
        kernel.imports.insert(0x2050, ("xboxkrnl.exe".into(), 102));
        machine.invalidate_gpr(13, 0x9010);
        assert!(matches!(
            kernel.call(&mut machine, 0x2050),
            Err(Fault::UnknownGpr {
                register: 13,
                provenance_pc: 0x9010
            })
        ));
        assert!(!kernel.calls[0].completed);

        // Process-type output is a real value even if incoming r3 is unknown.
        machine.mark_gprs_known(1 << 13);
        machine.ctx.gpr[13] = 0x6000;
        machine
            .memory
            .map(GuestAddr(0x6100), 0x4000_u32.to_be_bytes().to_vec())
            .unwrap();
        machine.memory.map(GuestAddr(0x6150), vec![0; 4]).unwrap();
        machine.memory.map(GuestAddr(0x4073), vec![1]).unwrap();
        machine.invalidate_gpr(3, 0x9014);
        kernel.call(&mut machine, 0x2050).unwrap();
        assert!(machine.gpr_known(3));
        assert_eq!(machine.ctx.gpr[3], 1);
        assert_eq!(kernel.calls[1].arguments[0], None);
        assert_eq!(kernel.calls[1].result, Some(1));
    }
}
