//! Read-only capacity observations for a caller-owned ordinary directory.
//! The local volume GUID comes from the retained handle, never a drive guess.
use std::{fs::File, io};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VolumeIdentity {
    pub guid_root: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VolumeCapacity {
    pub volume: VolumeIdentity,
    /// Quota-aware bytes available to the calling Windows user.
    pub available_to_caller: u64,
    /// Quota-aware total bytes available to the calling Windows user.
    pub total_available_to_caller: u64,
    /// Volume free space, before the calling user's quota restriction.
    pub total_free_on_volume: u64,
}

pub fn directory_volume_identity(directory: &File) -> io::Result<VolumeIdentity> {
    #[cfg(windows)]
    {
        windows::identity(directory)
    }
    #[cfg(not(windows))]
    {
        let _ = directory;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "directory volume identity requires Windows",
        ))
    }
}

/// Borrow the directory without closing it, moving a cursor or changing disk
/// state. Values are one observation, not a reservation or a stable promise.
/// Local GUID volumes only; unsupported shares/devices never become success.
pub fn directory_volume_capacity(directory: &File) -> io::Result<VolumeCapacity> {
    #[cfg(windows)]
    {
        windows::capacity(directory)
    }
    #[cfg(not(windows))]
    {
        let _ = directory;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "directory capacity requires Windows",
        ))
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::os::windows::{
        fs::MetadataExt,
        io::{AsHandle, AsRawHandle},
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_TYPE_DISK, GetDiskFreeSpaceExW, GetFileType,
        GetFinalPathNameByHandleW, VOLUME_NAME_GUID,
    };

    fn invalid(message: &'static str) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, message)
    }

    pub(super) fn identity(directory: &File) -> io::Result<VolumeIdentity> {
        let metadata = directory.metadata()?;
        if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(invalid("ordinary directory handle required"));
        }
        let borrowed = directory.as_handle();
        let handle = borrowed.as_raw_handle();
        // SAFETY: the caller owns this live borrowed handle throughout each call.
        if unsafe { GetFileType(handle) } != FILE_TYPE_DISK {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "disk directory required",
            ));
        }
        // The Windows extended path limit is 32767 UTF16 code units plus NUL.
        let mut buffer = vec![0u16; 32768];
        // SAFETY: writable aligned buffer, exact character count, borrowed handle.
        let length = unsafe {
            GetFinalPathNameByHandleW(
                handle,
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                VOLUME_NAME_GUID,
            )
        } as usize;
        if length == 0 {
            return Err(io::Error::last_os_error());
        }
        if length >= buffer.len() {
            return Err(invalid("bounded final path buffer too small"));
        }
        buffer.truncate(length);
        // Only the ASCII GUID root is consumed; descendant names may contain
        // UTF16 that cannot be represented as a Rust String.
        let root = buffer
            .get(..49)
            .ok_or_else(|| invalid("local volume GUID path required"))?;
        let root = String::from_utf16(root).map_err(|_| invalid("invalid volume GUID path"))?;
        if !root.is_ascii()
            || !root.starts_with(r"\\?\Volume{")
            || &root[47..] != "}\\"
            || root[11..47].bytes().enumerate().any(|(i, b)| {
                if [8, 13, 18, 23].contains(&i) {
                    b != b'-'
                } else {
                    !b.is_ascii_hexdigit()
                }
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "local volume GUID path required",
            ));
        }
        Ok(VolumeIdentity { guid_root: root })
    }

    pub(super) fn capacity(directory: &File) -> io::Result<VolumeCapacity> {
        let volume = identity(directory)?;
        let terminated: Vec<u16> = volume
            .guid_root
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let (mut available, mut total, mut free) = (0u64, 0u64, 0u64);
        // SAFETY: NUL-terminated local GUID root and three aligned live u64
        // buffers. Outputs are consumed only after a successful Win32 result.
        if unsafe {
            GetDiskFreeSpaceExW(terminated.as_ptr(), &mut available, &mut total, &mut free)
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if available > total || available > free {
            return Err(invalid("inconsistent native capacity counters"));
        }
        Ok(VolumeCapacity {
            volume,
            available_to_caller: available,
            total_available_to_caller: total,
            total_free_on_volume: free,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn genuine_borrowed_directory_query_keeps_handle_live_and_quota_fields_distinct() {
        use std::os::windows::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .custom_flags(0x0220_0000)
            .open(std::env::temp_dir())
            .unwrap();
        let identity = directory_volume_identity(&file).unwrap();
        let sample = directory_volume_capacity(&file).unwrap();
        assert_eq!(sample.volume, identity);
        assert!(sample.available_to_caller <= sample.total_available_to_caller);
        assert!(sample.available_to_caller <= sample.total_free_on_volume);
        assert!(file.metadata().unwrap().is_dir());
        assert_eq!(directory_volume_identity(&file).unwrap(), identity);
        let regular = File::open(std::env::current_exe().unwrap()).unwrap();
        assert!(directory_volume_capacity(&regular).is_err());
        assert!(directory_volume_identity(&File::open("NUL").unwrap()).is_err());
    }
    #[cfg(not(windows))]
    #[test]
    fn unsupported_host_does_not_supply_capacity_success() {
        let file = File::open(std::env::current_exe().unwrap()).unwrap();
        assert_eq!(
            directory_volume_capacity(&file).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            directory_volume_identity(&file).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
    }
}
