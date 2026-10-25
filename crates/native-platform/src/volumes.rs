//! Read-only logical-drive membership, not physical-media presence or access.
use std::io;

/// Assigned drive letters A..Z. This includes mapped shares and does not imply
/// that removable media are present, accessible, or suitable for title content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogicalDrives {
    pub assigned_letters: u32,
}

/// Observe actual host logical-drive membership. No drive is opened or changed.
/// A zero Win32 result is an error, never an invented empty topology.
pub fn query_logical_drives() -> io::Result<LogicalDrives> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::GetLogicalDrives;
        // SAFETY: GetLogicalDrives has no pointers, handles or input parameters.
        let mask = unsafe { GetLogicalDrives() };
        if mask == 0 {
            return Err(io::Error::last_os_error());
        }
        if mask & !0x03ff_ffff != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "logical-drive result contains non-letter bits",
            ));
        }
        Ok(LogicalDrives {
            assigned_letters: mask,
        })
    }
    #[cfg(not(windows))]
    {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "logical-drive membership currently requires Windows",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn actual_read_only_query_has_only_assigned_letter_bits() {
        let observation = query_logical_drives().unwrap();
        assert_ne!(observation.assigned_letters, 0);
        assert_eq!(observation.assigned_letters & !0x03ff_ffff, 0);
        // A second genuine observation is allowed to differ: hotplug is real.
        assert_ne!(query_logical_drives().unwrap().assigned_letters, 0);
    }

    #[cfg(not(windows))]
    #[test]
    fn unsupported_host_does_not_supply_an_empty_success() {
        assert_eq!(
            query_logical_drives().unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
    }
}
