//! Native NTSTATUS to Win32 error translation without guest pointers.

use std::io;

/// Translate the signed 32-bit NTSTATUS word through Windows' own ntdll table.
/// An unmapped status remains the native ERROR_MR_MID_NOT_FOUND result.
pub fn nt_status_to_dos_error(status: u32) -> io::Result<u32> {
    #[cfg(windows)]
    {
        // SAFETY: the system binding takes only a scalar NTSTATUS and returns
        // a scalar error code. No pointers, handles, or borrowed buffers cross
        // the call, and every 32-bit pattern is a valid status input.
        Ok(unsafe { windows_sys::Win32::Foundation::RtlNtStatusToDosError(status as i32) })
    }
    #[cfg(not(windows))]
    {
        let _ = status;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "native NTSTATUS conversion requires Windows",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn native_nt_status_to_dos_error_uses_the_windows_mapping() {
        assert_eq!(nt_status_to_dos_error(0).unwrap(), 0);
        assert_eq!(nt_status_to_dos_error(0xc000_00bb).unwrap(), 50);
    }

    #[cfg(not(windows))]
    #[test]
    fn native_nt_status_to_dos_error_is_explicitly_unsupported_elsewhere() {
        assert_eq!(
            nt_status_to_dos_error(0xc000_00bb).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
    }
}
