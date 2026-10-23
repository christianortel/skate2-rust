//! Read-only observation of the actual primary Windows display.
//!
//! This does not select a game window, change modes, create a graphics device,
//! or project native display data into console-specific video standards.
//! Windows documents the queried sizes as physical pixels, independent of DPI.
//! Refresh is the integer frequency reported by DEVMODE, not fractional timing.
//!
//! Sources: Microsoft Learn, `EnumDisplayDevicesW`, `EnumDisplaySettingsExW`,
//! and `DEVMODEA`/`DEVMODEW`; SDK 10.0.26100.0 `wingdi.h` and `winuser.h`.
//! <https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-enumdisplaysettingsexw>
//! <https://learn.microsoft.com/en-us/windows/win32/api/wingdi/ns-wingdi-devmodea>

use std::io;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanMode {
    Progressive,
    Interlaced,
}

/// A successful observation, not an atomic display-topology snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayMode {
    /// Windows display source name, such as `\\.\DISPLAY1`.
    pub device_name: String,
    pub width: u32,
    pub height: u32,
    pub scan_mode: ScanMode,
    /// Integer Hz reported by Windows. Values 0/1 mean a hardware default and
    /// are rejected instead of being represented as a measured frequency.
    pub reported_refresh_hz: u32,
}

/// Query the one attached primary desktop display, without changing its mode.
///
/// Selection is explicitly the primary desktop source. A future game-window
/// query must select that window's output instead. Missing fields, unavailable
/// numerical refresh, ambiguous selection, and failed queries return errors.
pub fn primary_display_mode() -> io::Result<DisplayMode> {
    #[cfg(windows)]
    {
        windows::primary_display_mode()
    }
    #[cfg(not(windows))]
    {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "native display observation is currently implemented only on Windows",
        ))
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use windows_sys::Win32::Graphics::Gdi::{
        DEVMODEW, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP, DISPLAY_DEVICE_MIRRORING_DRIVER,
        DISPLAY_DEVICE_PRIMARY_DEVICE, DISPLAY_DEVICEW, DM_DISPLAYFLAGS, DM_DISPLAYFREQUENCY,
        DM_INTERLACED, DM_PELSHEIGHT, DM_PELSWIDTH, ENUM_CURRENT_SETTINGS, EnumDisplayDevicesW,
        EnumDisplaySettingsExW,
    };

    const REQUIRED_FIELDS: u32 =
        DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFLAGS | DM_DISPLAYFREQUENCY;
    const MAX_DISPLAY_DEVICES: u32 = 256;

    struct NativeDisplay;

    pub(super) fn primary_display_mode() -> io::Result<DisplayMode> {
        query(&mut NativeDisplay)
    }

    trait DisplayApi {
        fn device(&mut self, index: u32) -> Option<DISPLAY_DEVICEW>;
        fn current_mode(&mut self, name: &[u16; 32]) -> io::Result<DEVMODEW>;
    }

    impl DisplayApi for NativeDisplay {
        fn device(&mut self, index: u32) -> Option<DISPLAY_DEVICEW> {
            let mut device = DISPLAY_DEVICEW {
                cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            // SAFETY: the binding defines the Windows ABI; device is a live,
            // aligned, correctly sized writable structure. A null device name
            // asks for adapters, and no pointers are retained by this query.
            let success = unsafe { EnumDisplayDevicesW(std::ptr::null(), index, &mut device, 0) };
            // The documented zero return also marks enumeration completion;
            // this API does not promise a meaningful GetLastError value.
            (success != 0).then_some(device)
        }

        fn current_mode(&mut self, name: &[u16; 32]) -> io::Result<DEVMODEW> {
            let mut mode = DEVMODEW {
                dmSize: std::mem::size_of::<DEVMODEW>() as u16,
                ..Default::default()
            };
            // SAFETY: query validated that name contains a nonempty terminated
            // UTF-16 name. Both buffers remain alive for this call. dmSize is
            // the public structure size; dmDriverExtra=0 requests no tail.
            let success = unsafe {
                EnumDisplaySettingsExW(name.as_ptr(), ENUM_CURRENT_SETTINGS, &mut mode, 0)
            };
            if success == 0 {
                // This API documents BOOL success, not a last-error contract.
                return Err(io::Error::other(
                    "Windows current display mode query failed",
                ));
            }
            Ok(mode)
        }
    }

    fn invalid(message: &'static str) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, message)
    }

    fn name(device: &DISPLAY_DEVICEW) -> io::Result<String> {
        let end = device
            .DeviceName
            .iter()
            .position(|&unit| unit == 0)
            .filter(|&end| end != 0)
            .ok_or_else(|| invalid("Windows primary display name is empty or unterminated"))?;
        String::from_utf16(&device.DeviceName[..end])
            .map_err(|_| invalid("Windows primary display name is not valid UTF-16"))
    }

    fn checked_mode(device_name: String, mode: &DEVMODEW) -> io::Result<DisplayMode> {
        if mode.dmFields & REQUIRED_FIELDS != REQUIRED_FIELDS {
            return Err(invalid("Windows display mode lacks required field flags"));
        }
        if mode.dmPelsWidth == 0 || mode.dmPelsHeight == 0 {
            return Err(invalid("Windows display dimensions must be nonzero"));
        }
        if mode.dmDisplayFrequency <= 1 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Windows reports a hardware-default refresh without a numerical frequency",
            ));
        }
        // SAFETY: dmFields includes DM_DISPLAYFLAGS, which identifies the
        // initialized dmDisplayFlags member of this Windows union.
        let flags = unsafe { mode.Anonymous2.dmDisplayFlags };
        // DM_GRAYSCALE is explicitly invalid in the current SDK. No other
        // display-mode bits have an established interpretation in this API.
        if flags & !DM_INTERLACED != 0 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Windows reports unsupported display-mode flags",
            ));
        }
        Ok(DisplayMode {
            device_name,
            width: mode.dmPelsWidth,
            height: mode.dmPelsHeight,
            scan_mode: if flags & DM_INTERLACED != 0 {
                ScanMode::Interlaced
            } else {
                ScanMode::Progressive
            },
            reported_refresh_hz: mode.dmDisplayFrequency,
        })
    }

    fn query(api: &mut impl DisplayApi) -> io::Result<DisplayMode> {
        let mut primary = None;
        for index in 0..MAX_DISPLAY_DEVICES {
            let Some(device) = api.device(index) else {
                let selected = primary.ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        "Windows has no attached primary display",
                    )
                })?;
                let device_name = name(&selected)?;
                let mode = api.current_mode(&selected.DeviceName)?;
                return checked_mode(device_name, &mode);
            };
            if device.StateFlags
                & (DISPLAY_DEVICE_ATTACHED_TO_DESKTOP | DISPLAY_DEVICE_PRIMARY_DEVICE)
                != DISPLAY_DEVICE_ATTACHED_TO_DESKTOP | DISPLAY_DEVICE_PRIMARY_DEVICE
            {
                continue;
            }
            if device.StateFlags & DISPLAY_DEVICE_MIRRORING_DRIVER != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Windows primary display is a mirroring pseudo-device",
                ));
            }
            if primary.replace(device).is_some() {
                return Err(invalid(
                    "Windows reports multiple attached primary displays",
                ));
            }
        }
        Err(invalid(
            "Windows display enumeration exceeded its bounded limit",
        ))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        struct TestApi {
            devices: Vec<DISPLAY_DEVICEW>,
            mode: Option<DEVMODEW>,
            queried: Vec<String>,
        }

        impl DisplayApi for TestApi {
            fn device(&mut self, index: u32) -> Option<DISPLAY_DEVICEW> {
                self.devices.get(index as usize).copied()
            }
            fn current_mode(&mut self, name: &[u16; 32]) -> io::Result<DEVMODEW> {
                self.queried.push(String::from_utf16_lossy(
                    &name[..name.iter().position(|&unit| unit == 0).unwrap()],
                ));
                self.mode
                    .ok_or_else(|| io::Error::other("display disconnected during query"))
            }
        }

        fn device(name: &str, flags: u32) -> DISPLAY_DEVICEW {
            let mut device = DISPLAY_DEVICEW {
                StateFlags: flags,
                ..Default::default()
            };
            for (slot, value) in device.DeviceName.iter_mut().zip(name.encode_utf16()) {
                *slot = value;
            }
            device
        }

        fn mode() -> DEVMODEW {
            let mut mode = DEVMODEW {
                dmFields: REQUIRED_FIELDS,
                dmPelsWidth: 3840,
                dmPelsHeight: 2160,
                dmDisplayFrequency: 120,
                ..Default::default()
            };
            mode.Anonymous2.dmDisplayFlags = 0;
            mode
        }

        fn api() -> TestApi {
            TestApi {
                devices: vec![device(
                    r"\\.\DISPLAY3",
                    DISPLAY_DEVICE_ATTACHED_TO_DESKTOP | DISPLAY_DEVICE_PRIMARY_DEVICE,
                )],
                mode: Some(mode()),
                queried: Vec::new(),
            }
        }

        #[test]
        fn selects_the_attached_primary_by_identity_and_observes_both_scan_modes() {
            let mut api = api();
            api.devices
                .insert(0, device(r"\\.\DISPLAY1", DISPLAY_DEVICE_PRIMARY_DEVICE));
            api.devices.insert(
                1,
                device(r"\\.\DISPLAY2", DISPLAY_DEVICE_ATTACHED_TO_DESKTOP),
            );
            for (flags, expected) in [
                (0, ScanMode::Progressive),
                (DM_INTERLACED, ScanMode::Interlaced),
            ] {
                api.mode.as_mut().unwrap().Anonymous2.dmDisplayFlags = flags;
                let actual = query(&mut api).unwrap();
                assert_eq!(
                    actual,
                    DisplayMode {
                        device_name: r"\\.\DISPLAY3".to_owned(),
                        width: 3840,
                        height: 2160,
                        scan_mode: expected,
                        reported_refresh_hz: 120,
                    }
                );
            }
            assert_eq!(api.queried, [r"\\.\DISPLAY3", r"\\.\DISPLAY3"]);
        }

        #[test]
        fn refuses_missing_fields_zero_dimensions_and_unavailable_or_unknown_metadata() {
            for flag in [
                DM_PELSWIDTH,
                DM_PELSHEIGHT,
                DM_DISPLAYFLAGS,
                DM_DISPLAYFREQUENCY,
            ] {
                let mut api = api();
                api.mode.as_mut().unwrap().dmFields &= !flag;
                assert_eq!(
                    query(&mut api).unwrap_err().kind(),
                    io::ErrorKind::InvalidData
                );
            }
            for field in 0..5 {
                let mut api = api();
                let mode = api.mode.as_mut().unwrap();
                match field {
                    0 => mode.dmPelsWidth = 0,
                    1 => mode.dmPelsHeight = 0,
                    2 => mode.dmDisplayFrequency = 0,
                    3 => mode.dmDisplayFrequency = 1,
                    4 => mode.Anonymous2.dmDisplayFlags = 0x8000_0000,
                    _ => unreachable!(),
                }
                assert!(query(&mut api).is_err());
            }
        }

        #[test]
        fn rejects_absent_ambiguous_mirrored_or_unbounded_selection_without_querying() {
            let cases = [
                Vec::new(),
                vec![device("detached", DISPLAY_DEVICE_PRIMARY_DEVICE)],
                vec![device("secondary", DISPLAY_DEVICE_ATTACHED_TO_DESKTOP)],
                vec![api().devices[0], api().devices[0]],
                vec![device(
                    "mirror",
                    DISPLAY_DEVICE_PRIMARY_DEVICE
                        | DISPLAY_DEVICE_ATTACHED_TO_DESKTOP
                        | DISPLAY_DEVICE_MIRRORING_DRIVER,
                )],
                vec![
                    device("secondary", DISPLAY_DEVICE_ATTACHED_TO_DESKTOP);
                    MAX_DISPLAY_DEVICES as usize
                ],
            ];
            for devices in cases {
                let mut api = TestApi { devices, ..api() };
                assert!(query(&mut api).is_err());
                assert!(api.queried.is_empty());
            }
        }

        #[test]
        fn rejects_malformed_names_and_propagates_actual_mode_query_failure() {
            for bad_name in [[0; 32], [b'x' as u16; 32], {
                let mut name = [0; 32];
                name[0] = 0xd800;
                name
            }] {
                let mut api = api();
                api.devices[0].DeviceName = bad_name;
                assert_eq!(
                    query(&mut api).unwrap_err().kind(),
                    io::ErrorKind::InvalidData
                );
                assert!(api.queried.is_empty());
            }
            let mut api = api();
            api.mode = None;
            assert_eq!(
                query(&mut api).unwrap_err().to_string(),
                "display disconnected during query"
            );
        }

        #[test]
        #[ignore = "requires an interactive Windows desktop; run explicitly for host evidence"]
        fn observes_the_actual_windows_primary_display() {
            let actual = primary_display_mode().unwrap();
            println!("actual primary display: {actual:?}");
            assert!(!actual.device_name.is_empty());
            assert!(actual.width > 0 && actual.height > 0 && actual.reported_refresh_hz > 1);
        }
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    #[test]
    fn unsupported_platform_does_not_invent_a_mode() {
        assert_eq!(
            super::primary_display_mode().unwrap_err().kind(),
            std::io::ErrorKind::Unsupported
        );
    }
}
