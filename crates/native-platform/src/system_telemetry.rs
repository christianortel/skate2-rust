//! Read-only native system observations for caller-scoped telemetry policies.
//! These values do not describe console hardware, speaker channels or playback.

use std::io;

/// The actual default Windows render endpoint for the console role.
/// The endpoint ID is opaque; `form_factor` is the raw Windows property value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefaultRenderEndpoint {
    pub endpoint_id: String,
    pub form_factor: u32,
}

/// Read the default eRender/eConsole endpoint and its form-factor property.
/// All COM references, apartment ownership and allocated strings remain local
/// to this call. Only the owned observation crosses this API.
pub fn default_render_console_endpoint() -> io::Result<DefaultRenderEndpoint> {
    #[cfg(windows)]
    {
        windows::default_render_console_endpoint()
    }
    #[cfg(not(windows))]
    {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "default render endpoint observations are implemented only on Windows",
        ))
    }
}

/// Read the actual Windows current-user UI LANGID without mapping or fallback.
pub fn user_default_ui_language() -> io::Result<u16> {
    #[cfg(windows)]
    {
        windows::user_default_ui_language()
    }
    #[cfg(not(windows))]
    {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "user UI language observations are implemented only on Windows",
        ))
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::{ffi::c_void, marker::PhantomData, ptr::NonNull, rc::Rc};
    use windows_sys::{
        Win32::{
            Foundation::PROPERTYKEY,
            Globalization::GetUserDefaultUILanguage,
            Media::Audio::{MMDeviceEnumerator, PKEY_AudioEndpoint_FormFactor, eConsole, eRender},
            System::{
                Com::{
                    CLSCTX_INPROC_SERVER, COINIT_DISABLE_OLE1DDE, COINIT_MULTITHREADED,
                    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, STGM_READ,
                    StructuredStorage::{PROPVARIANT, PropVariantClear},
                },
                Variant::VT_UI4,
            },
        },
        core::{GUID, HRESULT, IUnknown_Vtbl},
    };

    // The cached Microsoft generated IMMDeviceEnumerator interface declaration
    // supplies this IID; windows-sys exports its class/property constants but
    // does not export this COM interface declaration.
    const IID_IMM_DEVICE_ENUMERATOR: GUID = GUID::from_u128(0xa95664d2_9614_4f35_a746_de8db63617e6);
    const MAX_ENDPOINT_ID_UNITS: usize = 32_768;

    // These are the exact C vtable prefixes through the final method used.
    // Unused preceding methods still occupy their native function-pointer slot.
    #[repr(C)]
    struct EnumeratorVtable {
        _unknown: IUnknown_Vtbl,
        _enum_audio_endpoints: usize,
        get_default_audio_endpoint:
            unsafe extern "system" fn(*mut c_void, i32, i32, *mut *mut c_void) -> HRESULT,
    }

    #[repr(C)]
    struct DeviceVtable {
        _unknown: IUnknown_Vtbl,
        _activate: usize,
        open_property_store:
            unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT,
        get_id: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> HRESULT,
    }

    #[repr(C)]
    struct PropertyStoreVtable {
        _unknown: IUnknown_Vtbl,
        _get_count: usize,
        _get_at: usize,
        get_value:
            unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *mut PROPVARIANT) -> HRESULT,
    }

    fn check_hresult(operation: &str, result: HRESULT) -> io::Result<()> {
        if result < 0 {
            Err(io::Error::other(format!(
                "{operation} failed with HRESULT 0x{:08X}",
                result as u32
            )))
        } else {
            Ok(())
        }
    }

    struct Apartment {
        _local: PhantomData<Rc<()>>,
    }

    impl Apartment {
        fn initialize() -> io::Result<Self> {
            // SAFETY: the reserved pointer is null; only this calling thread's
            // apartment count is acquired. S_FALSE is also balanced by Drop.
            // Incompatible existing apartments remain errors, never borrowed
            // implicitly or uninitialized by this guard.
            let result = unsafe {
                CoInitializeEx(
                    std::ptr::null(),
                    (COINIT_MULTITHREADED | COINIT_DISABLE_OLE1DDE) as u32,
                )
            };
            check_hresult("CoInitializeEx", result)?;
            Ok(Self {
                _local: PhantomData,
            })
        }
    }

    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: this !Send guard owns exactly one successful initialization
            // on the current thread, and outlives every local COM reference.
            unsafe { CoUninitialize() };
        }
    }

    struct ComReference {
        pointer: NonNull<c_void>,
        _local: PhantomData<Rc<()>>,
    }

    impl ComReference {
        fn from_result(pointer: *mut c_void, operation: &str) -> io::Result<Self> {
            let pointer = NonNull::new(pointer).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{operation} returned a null interface after success"),
                )
            })?;
            Ok(Self {
                pointer,
                _local: PhantomData,
            })
        }

        unsafe fn vtable<T>(&self) -> &T {
            // SAFETY: the caller identifies the actual interface acquired from
            // Windows. Its first field is a native pointer to that C vtable.
            unsafe { &**self.pointer.as_ptr().cast::<*const T>() }
        }
    }

    impl Drop for ComReference {
        fn drop(&mut self) {
            // SAFETY: every successfully acquired counted COM interface begins
            // with IUnknown. This local !Send guard releases that one reference
            // on the same thread before its apartment guard is dropped.
            unsafe {
                (self.vtable::<IUnknown_Vtbl>().Release)(self.pointer.as_ptr());
            }
        }
    }

    struct PropertyValue {
        value: PROPVARIANT,
        _local: PhantomData<Rc<()>>,
    }

    impl PropertyValue {
        fn empty() -> Self {
            Self {
                value: PROPVARIANT::default(),
                _local: PhantomData,
            }
        }

        fn unsigned_word(&self) -> io::Result<u32> {
            // SAFETY: reading vt is valid for the zero-initialized PROPVARIANT
            // before and after GetValue. Only the exact VT_UI4 member is read.
            let variant = unsafe { &self.value.Anonymous.Anonymous };
            if variant.vt != VT_UI4 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "PKEY_AudioEndpoint_FormFactor returned VARTYPE {} instead of VT_UI4",
                        variant.vt
                    ),
                ));
            }
            // SAFETY: the checked VT_UI4 discriminant selects this u32 member.
            Ok(unsafe { variant.Anonymous.ulVal })
        }
    }

    impl Drop for PropertyValue {
        fn drop(&mut self) {
            // SAFETY: this is our initialized PROPVARIANT populated only by
            // Windows GetValue. Cleanup also runs on HRESULT/type errors and
            // precedes release of the store and apartment. Drop cannot report
            // cleanup HRESULTs; no property allocation escapes this guard.
            unsafe {
                PropVariantClear(&mut self.value);
            }
        }
    }

    struct TaskString {
        pointer: NonNull<u16>,
        _local: PhantomData<Rc<()>>,
    }

    impl TaskString {
        fn from_result(pointer: *mut u16) -> io::Result<Self> {
            Ok(Self {
                pointer: NonNull::new(pointer).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "IMMDevice::GetId returned null")
                })?,
                _local: PhantomData,
            })
        }

        fn owned_string(&self) -> io::Result<String> {
            let mut length = 0;
            while length < MAX_ENDPOINT_ID_UNITS {
                // SAFETY: successful GetId supplies a valid NUL-terminated
                // UTF-16 string owned until this guard frees it. Stop at NUL;
                // the explicit limit also bounds work/allocation.
                if unsafe { *self.pointer.as_ptr().add(length) } == 0 {
                    if length == 0 {
                        break;
                    }
                    // SAFETY: the observed string has this many initialized
                    // UTF-16 code units before its terminator and remains live.
                    let units =
                        unsafe { std::slice::from_raw_parts(self.pointer.as_ptr(), length) };
                    return String::from_utf16(units).map_err(|_| {
                        io::Error::new(io::ErrorKind::InvalidData, "endpoint ID is invalid UTF-16")
                    });
                }
                length += 1;
            }
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "endpoint ID is empty or exceeds the native query bound",
            ))
        }
    }

    impl Drop for TaskString {
        fn drop(&mut self) {
            // SAFETY: GetId allocated this string with the COM task allocator;
            // this guard frees it once, including UTF-16/bounds failure paths.
            unsafe { CoTaskMemFree(self.pointer.as_ptr().cast()) };
        }
    }

    pub(super) fn default_render_console_endpoint() -> io::Result<DefaultRenderEndpoint> {
        // Acquisition order intentionally makes the apartment the last Drop.
        let _apartment = Apartment::initialize()?;
        let mut pointer = std::ptr::null_mut();
        // SAFETY: exact documented class/IID, no aggregation and a valid output
        // pointer. A successful call supplies one counted enumerator reference.
        let result = unsafe {
            CoCreateInstance(
                &MMDeviceEnumerator,
                std::ptr::null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_IMM_DEVICE_ENUMERATOR,
                &mut pointer,
            )
        };
        check_hresult("CoCreateInstance(MMDeviceEnumerator)", result)?;
        let enumerator = ComReference::from_result(pointer, "CoCreateInstance")?;
        let mut pointer = std::ptr::null_mut();
        // SAFETY: the acquired IID identifies this exact enumerator vtable;
        // eRender/eConsole are documented inputs and the out pointer is writable.
        let result = unsafe {
            (enumerator
                .vtable::<EnumeratorVtable>()
                .get_default_audio_endpoint)(
                enumerator.pointer.as_ptr(),
                eRender,
                eConsole,
                &mut pointer,
            )
        };
        check_hresult("IMMDeviceEnumerator::GetDefaultAudioEndpoint", result)?;
        let device = ComReference::from_result(pointer, "GetDefaultAudioEndpoint")?;
        let mut pointer = std::ptr::null_mut();
        // SAFETY: GetDefaultAudioEndpoint returned this counted IMMDevice;
        // STGM_READ requests no writable property access.
        let result = unsafe {
            (device.vtable::<DeviceVtable>().open_property_store)(
                device.pointer.as_ptr(),
                STGM_READ,
                &mut pointer,
            )
        };
        check_hresult("IMMDevice::OpenPropertyStore", result)?;
        let properties = ComReference::from_result(pointer, "OpenPropertyStore")?;
        let mut value = PropertyValue::empty();
        // SAFETY: OpenPropertyStore returned this counted IPropertyStore; the
        // key is from the Windows binding and the PROPVARIANT is initialized.
        let result = unsafe {
            (properties.vtable::<PropertyStoreVtable>().get_value)(
                properties.pointer.as_ptr(),
                &PKEY_AudioEndpoint_FormFactor,
                &mut value.value,
            )
        };
        check_hresult("IPropertyStore::GetValue(FormFactor)", result)?;
        let form_factor = value.unsigned_word()?;
        let mut pointer = std::ptr::null_mut();
        // SAFETY: same live IMMDevice and valid writable output string pointer.
        let result = unsafe {
            (device.vtable::<DeviceVtable>().get_id)(device.pointer.as_ptr(), &mut pointer)
        };
        check_hresult("IMMDevice::GetId", result)?;
        let id = TaskString::from_result(pointer)?;
        let endpoint_id = id.owned_string()?;
        Ok(DefaultRenderEndpoint {
            endpoint_id,
            form_factor,
        })
    }

    pub(super) fn user_default_ui_language() -> io::Result<u16> {
        // SAFETY: this read-only Windows call takes no pointers and returns the
        // actual current-user LANGID. It has no GetLastError/HRESULT protocol.
        let language = unsafe { GetUserDefaultUILanguage() };
        if language == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "GetUserDefaultUILanguage returned a zero LANGID",
            ));
        }
        Ok(language)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn form_factor_requires_exact_unsigned_word_property_without_defaulting() {
            let mut value = PropertyValue::empty();
            assert_eq!(
                value.unsigned_word().unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
            // The owned test PROPVARIANT is initialized above; assigning its
            // discriminant and union member needs no union-value read.
            value.value.Anonymous.Anonymous.vt = VT_UI4;
            value.value.Anonymous.Anonymous.Anonymous.ulVal = u32::MAX;
            assert_eq!(value.unsigned_word().unwrap(), u32::MAX);
        }

        #[test]
        #[ignore = "requires a Windows default render endpoint; run explicitly for host evidence"]
        fn observes_actual_default_render_console_endpoint() {
            let actual = default_render_console_endpoint().unwrap();
            println!("actual default render console endpoint: {actual:?}");
            assert!(!actual.endpoint_id.is_empty());
        }

        #[test]
        fn observes_actual_user_default_ui_language() {
            let actual = user_default_ui_language().unwrap();
            println!("actual current-user UI LANGID: 0x{actual:04X}");
            assert_ne!(actual, 0);
        }
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    #[test]
    fn unsupported_platform_does_not_invent_endpoint_or_language() {
        assert_eq!(
            super::default_render_console_endpoint().unwrap_err().kind(),
            std::io::ErrorKind::Unsupported
        );
        assert_eq!(
            super::user_default_ui_language().unwrap_err().kind(),
            std::io::ErrorKind::Unsupported
        );
    }
}
