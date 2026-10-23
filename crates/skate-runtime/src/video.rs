//! Bounded native PC display policy for the verified Skate 2 XAM977 callers.
//!
//! The accepted desktop is progressive, exactly 16:9, and at least 1280x720.
//! VideoStandard=0 is an explicit native-unspecified extension, not an XDK
//! analog-standard enum or a value inferred from Windows CCD metadata. The
//! verified wide renderer path does not read that field. Other profiles and
//! unverified caller sites remain unavailable.
//!
//! Original-image field-use contract: six direct calls in five functions,
//! 665 original words, image SHA256
//! de86d0d44ba52271f884d8c17557332757f3589431e7b9c330dd7bfd9c1f8e11.
//! The frontend must bind the original image/code identity. This adapter checks
//! the specific call site and BL word, not the complete image hash.

use native_platform::display::{DisplayMode, ScanMode};
use ppc_runtime::{Fault, GuestAddr, Machine};
use serde::Serialize;
use std::io;

pub const XAM_GET_VIDEO_MODE_TARGET: u32 = 0x82d0_80dc;
const OUTPUT_BYTES: usize = 48;
const VERIFIED_CALLS: [(u32, u32); 6] = [
    (0x8269_cb38, 0x4866_b5a5),
    (0x826a_0250, 0x4866_7e8d),
    (0x828b_3d68, 0x4845_4375),
    (0x828b_3da4, 0x4845_4339),
    (0x829f_e6ac, 0x4830_9a31),
    (0x82cf_71d4, 0x4801_0f09),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum VideoProfile {
    NativeWideProgressiveDesktopV1,
}

/// Audit of a committed native observation. No guest return value is invented.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct VideoModeReceipt {
    pub profile: VideoProfile,
    pub source: &'static str,
    pub caller_pc: u32,
    pub caller_word: u32,
    pub output_address: u32,
    pub native_device_name: String,
    pub width: u32,
    pub height: u32,
    /// DEVMODE integer frequency, before the API's required f32 conversion.
    pub reported_refresh_hz: u32,
    pub output_words: [u32; 12],
    pub video_standard_is_native_unspecified: bool,
}

fn unavailable(target: u32) -> Fault {
    Fault::ServiceUnavailable { target }
}

/// Observe the actual Windows primary display and publish all 48 bytes only
/// after validating the caller, output, host observation and bounded policy.
/// Requires exclusive process ownership. The XAM API is void: successful
/// publication invalidates r3 provenance while preserving its numeric storage.
/// Query failure has no title-memory effects, provenance change or receipt.
pub fn query_native_wide_desktop(
    machine: &mut Machine,
    target: u32,
) -> Result<VideoModeReceipt, Fault> {
    query_with(
        machine,
        target,
        native_platform::display::primary_display_mode,
    )
}

fn query_with(
    machine: &mut Machine,
    target: u32,
    observe: impl FnOnce() -> io::Result<DisplayMode>,
) -> Result<VideoModeReceipt, Fault> {
    if target != XAM_GET_VIDEO_MODE_TARGET || !machine.exclusive_single_thread {
        return Err(unavailable(target));
    }
    machine.require_known_gprs(1 << 3)?;
    let raw_address = machine.ctx.gpr[3];
    let address = raw_address as u32;
    if address == 0
        || (raw_address != u64::from(address) && raw_address != address as i32 as i64 as u64)
    {
        return Err(unavailable(target));
    }
    let pc = machine.last_pc.ok_or_else(|| unavailable(target))?;
    let (_, expected_word) = VERIFIED_CALLS
        .iter()
        .find(|(caller, _)| *caller == pc)
        .ok_or_else(|| unavailable(target))?;
    let caller_word = machine.memory.load_u32(GuestAddr(pc))?;
    if caller_word != *expected_word {
        return Err(unavailable(target));
    }
    machine
        .memory
        .validate_range(GuestAddr(address), OUTPUT_BYTES, 4)?;
    // Validate everything before the host query and before output publication.
    // The safe native query never borrows title memory or changes display mode.
    let mode = observe().map_err(|_| unavailable(target))?;
    if mode.scan_mode != ScanMode::Progressive
        || mode.width < 1280
        || mode.height < 720
        || u64::from(mode.width) * 9 != u64::from(mode.height) * 16
        || mode.reported_refresh_hz <= 1
        || mode.device_name.is_empty()
        || mode.device_name.contains('\0')
    {
        return Err(unavailable(target));
    }
    let words = [
        mode.width,
        mode.height,
        0,
        1,
        1,
        (mode.reported_refresh_hz as f32).to_bits(),
        0, // Native-unspecified extension; never an observed analog standard.
        0,
        0,
        0,
        0,
        0,
    ];
    let mut bytes = [0; OUTPUT_BYTES];
    for (destination, word) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(words) {
        destination.copy_from_slice(&word.to_be_bytes());
    }
    let receipt = VideoModeReceipt {
        profile: VideoProfile::NativeWideProgressiveDesktopV1,
        source: "native Windows primary display; DEVMODE integer refresh",
        caller_pc: pc,
        caller_word,
        output_address: address,
        native_device_name: mode.device_name,
        width: mode.width,
        height: mode.height,
        reported_refresh_hz: mode.reported_refresh_hz,
        output_words: words,
        video_standard_is_native_unspecified: true,
    };
    // One checked write publishes the complete response. All fallible policy
    // and host work is complete; no partial field updates can escape failure.
    machine.memory.write(GuestAddr(address), bytes, 4)?;
    machine.invalidate_gpr(3, pc);
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode() -> DisplayMode {
        DisplayMode {
            device_name: r"\\.\DISPLAY1".to_owned(),
            width: 1920,
            height: 1080,
            scan_mode: ScanMode::Progressive,
            reported_refresh_hz: 144,
        }
    }

    fn machine() -> Machine {
        let mut machine = Machine::default();
        machine.exclusive_single_thread = true;
        machine.last_pc = Some(0x829f_e6ac);
        machine
            .memory
            .map(GuestAddr(0x1000), vec![0xa5; 64])
            .unwrap();
        for (pc, word) in VERIFIED_CALLS {
            machine
                .memory
                .map(GuestAddr(pc), word.to_be_bytes().to_vec())
                .unwrap();
        }
        machine.ctx.gpr = std::array::from_fn(|i| i as u64 * 0x10203);
        machine.ctx.gpr[3] = 0x1008;
        machine.invalidate_gpr(4, 0x1234);
        machine
    }

    fn memory(machine: &Machine) -> Vec<(u32, Vec<u8>)> {
        machine
            .memory
            .regions()
            .map(|(a, bytes)| (a.0, bytes.to_vec()))
            .collect()
    }

    #[test]
    fn accepted_profile_writes_exact_be_words_and_marks_void_result_unknown() {
        for (pc, _) in VERIFIED_CALLS {
            let mut m = machine();
            m.last_pc = Some(pc);
            let registers = m.ctx.gpr;
            let mut origins: Vec<_> = (0..32).map(|i| m.gpr_unknown_origin(i)).collect();
            let receipt = query_with(&mut m, XAM_GET_VIDEO_MODE_TARGET, || Ok(mode())).unwrap();
            let expected = [1920u32, 1080, 0, 1, 1, 0x4310_0000, 0, 0, 0, 0, 0, 0];
            let expected_bytes: Vec<_> = expected.into_iter().flat_map(u32::to_be_bytes).collect();
            assert_eq!(
                m.memory
                    .read::<48>(GuestAddr(0x1008), 4)
                    .unwrap()
                    .as_slice(),
                expected_bytes
            );
            assert_eq!(m.memory.read::<8>(GuestAddr(0x1000), 4).unwrap(), [0xa5; 8]);
            assert_eq!(m.memory.read::<8>(GuestAddr(0x1038), 4).unwrap(), [0xa5; 8]);
            assert_eq!(m.ctx.gpr, registers);
            origins[3] = Some(pc);
            assert_eq!(
                (0..32).map(|i| m.gpr_unknown_origin(i)).collect::<Vec<_>>(),
                origins
            );
            assert_eq!(receipt.output_words, expected);
            assert_eq!(receipt.caller_pc, pc);
            assert_eq!(
                receipt.profile,
                VideoProfile::NativeWideProgressiveDesktopV1
            );
            assert!(receipt.video_standard_is_native_unspecified);
        }
    }

    #[test]
    fn invalid_pointer_caller_and_ownership_fail_before_observation_without_effects() {
        for case in 0..11 {
            let mut m = machine();
            let mut target = XAM_GET_VIDEO_MODE_TARGET;
            match case {
                0 => m.ctx.gpr[3] = 0,
                1 => m.ctx.gpr[3] = 0x1009,
                2 => m.ctx.gpr[3] = 0x1014,
                3 => m.ctx.gpr[3] = 0xffff_fff0,
                4 => m.ctx.gpr[3] = 0x1_0000_1008,
                5 => m.invalidate_gpr(3, 0x12345678),
                6 => m.last_pc = None,
                7 => m.last_pc = Some(0x829f_e6b0),
                8 => m
                    .memory
                    .store_u32(GuestAddr(0x829f_e6ac), 0x60000000)
                    .unwrap(),
                9 => m.exclusive_single_thread = false,
                10 => target += 4,
                _ => unreachable!(),
            }
            let before = memory(&m);
            let registers = m.ctx.gpr;
            assert!(query_with(&mut m, target, || panic!("invalid input queried host")).is_err());
            assert_eq!(memory(&m), before);
            assert_eq!(m.ctx.gpr, registers);
        }
    }

    #[test]
    fn unsupported_profiles_and_host_failure_preserve_the_complete_output() {
        for case in 0..9 {
            let mut m = machine();
            let before = memory(&m);
            let mut observed = mode();
            match case {
                0 => {
                    observed.width = 1024;
                    observed.height = 576;
                }
                1 => {
                    observed.width = 1920;
                    observed.height = 1200;
                }
                2 => {
                    observed.width = 3440;
                    observed.height = 1440;
                }
                3 => observed.scan_mode = ScanMode::Interlaced,
                4 => observed.reported_refresh_hz = 0,
                5 => observed.reported_refresh_hz = 1,
                6 => observed.device_name.clear(),
                7 => observed.device_name.push('\0'),
                8 => {
                    observed.width = u32::MAX;
                    observed.height = u32::MAX;
                }
                _ => unreachable!(),
            }
            assert!(query_with(&mut m, XAM_GET_VIDEO_MODE_TARGET, || Ok(observed)).is_err());
            assert_eq!(memory(&m), before);
        }
        let mut m = machine();
        let before = memory(&m);
        assert!(
            query_with(&mut m, XAM_GET_VIDEO_MODE_TARGET, || Err(io::Error::other(
                "display unavailable"
            )))
            .is_err()
        );
        assert_eq!(memory(&m), before);
    }

    #[test]
    fn signed_pointer_form_is_supported_but_output_cannot_cross_mappings() {
        let mut m = machine();
        m.memory
            .map(GuestAddr(0x9000_0000), vec![0x5a; 48])
            .unwrap();
        m.ctx.gpr[3] = 0xffff_ffff_9000_0000;
        let receipt = query_with(&mut m, XAM_GET_VIDEO_MODE_TARGET, || Ok(mode())).unwrap();
        assert_eq!(receipt.output_address, 0x9000_0000);
        let mut m = machine();
        m.memory.map(GuestAddr(0x2000), vec![0x5a; 24]).unwrap();
        m.memory.map(GuestAddr(0x2018), vec![0x5a; 24]).unwrap();
        m.ctx.gpr[3] = 0x2000;
        let before = memory(&m);
        assert!(
            query_with(&mut m, XAM_GET_VIDEO_MODE_TARGET, || panic!(
                "partial mapping queried host"
            ))
            .is_err()
        );
        assert_eq!(memory(&m), before);
    }
}
