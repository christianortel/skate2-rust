//! Small native operating-system boundaries with safe owned/borrowed APIs.
//! No guest pointer, guessed metadata, or emulator interface crosses this API.
#![deny(unsafe_op_in_unsafe_fn)]

use std::{fs::File, io};
pub mod capacity;
pub mod delay;
pub mod display;
pub mod input;
pub mod network;
pub mod network_adapter;
pub mod status;
pub mod system_telemetry;
pub mod thread;
pub mod volumes;

/// Actual information queried from an already-open native file handle.
/// Times are unsigned FILETIME ticks (100 ns since 1601-01-01 UTC).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileInformation {
    pub creation_time: u64,
    pub last_access_time: u64,
    pub last_write_time: u64,
    pub change_time: u64,
    pub allocation_size: u64,
    pub end_of_file: u64,
    pub attributes: u32,
}

/// Query a regular disk file without transferring ownership or moving its
/// cursor. The two Windows queries do not promise an atomic metadata snapshot;
/// callers requiring immutable content must validate their own identity/size.
pub fn file_information(file: &File) -> io::Result<FileInformation> {
    #[cfg(windows)]
    {
        windows::file_information(file)
    }
    #[cfg(not(windows))]
    {
        let _ = file;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "native file information is currently implemented only on Windows",
        ))
    }
}

/// Query an already-open ordinary directory without changing its handle,
/// ownership or attributes. Basic and standard information must both identify
/// a nondeleting directory; reparse points and negative metadata are rejected.
/// The two OS queries do not constitute an atomic metadata snapshot.
pub fn directory_information(directory: &File) -> io::Result<FileInformation> {
    #[cfg(windows)]
    {
        windows::directory_information(directory)
    }
    #[cfg(not(windows))]
    {
        let _ = directory;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "native directory information is currently implemented only on Windows",
        ))
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::os::windows::io::{AsHandle, AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO,
        FILE_STANDARD_INFO, FILE_TYPE_DISK, FileBasicInfo, FileStandardInfo,
        GetFileInformationByHandleEx, GetFileType,
    };

    fn nonnegative(value: i64) -> io::Result<u64> {
        u64::try_from(value).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "negative native file metadata")
        })
    }

    fn checked_information(
        basic: &FILE_BASIC_INFO,
        standard: &FILE_STANDARD_INFO,
    ) -> io::Result<FileInformation> {
        if standard.Directory
            || standard.DeletePending
            || basic.FileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "native metadata requires a regular nondeleting file",
            ));
        }
        Ok(FileInformation {
            creation_time: nonnegative(basic.CreationTime)?,
            last_access_time: nonnegative(basic.LastAccessTime)?,
            last_write_time: nonnegative(basic.LastWriteTime)?,
            change_time: nonnegative(basic.ChangeTime)?,
            allocation_size: nonnegative(standard.AllocationSize)?,
            end_of_file: nonnegative(standard.EndOfFile)?,
            attributes: basic.FileAttributes,
        })
    }

    fn checked_directory_information(
        basic: &FILE_BASIC_INFO,
        standard: &FILE_STANDARD_INFO,
    ) -> io::Result<FileInformation> {
        if !standard.Directory
            || standard.DeletePending
            || basic.FileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0
            || basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "native metadata requires an ordinary nondeleting directory",
            ));
        }
        Ok(FileInformation {
            creation_time: nonnegative(basic.CreationTime)?,
            last_access_time: nonnegative(basic.LastAccessTime)?,
            last_write_time: nonnegative(basic.LastWriteTime)?,
            change_time: nonnegative(basic.ChangeTime)?,
            allocation_size: nonnegative(standard.AllocationSize)?,
            end_of_file: nonnegative(standard.EndOfFile)?,
            attributes: basic.FileAttributes,
        })
    }

    pub(super) fn file_information(file: &File) -> io::Result<FileInformation> {
        query_information(file, checked_information)
    }

    pub(super) fn directory_information(directory: &File) -> io::Result<FileInformation> {
        query_information(directory, checked_directory_information)
    }

    fn query_information(
        file: &File,
        validate: fn(&FILE_BASIC_INFO, &FILE_STANDARD_INFO) -> io::Result<FileInformation>,
    ) -> io::Result<FileInformation> {
        let borrowed = file.as_handle();
        let handle = borrowed.as_raw_handle();
        // SAFETY: std::File owns this valid handle for the complete call. The
        // borrow remains alive and no operation here closes or changes it.
        let kind = unsafe { GetFileType(handle) };
        if kind != FILE_TYPE_DISK {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "native metadata requires a disk file",
            ));
        }
        let mut basic = FILE_BASIC_INFO::default();
        let mut standard = FILE_STANDARD_INFO::default();
        // SAFETY: the binding supplies the C ABI and structure layout. This
        // writable aligned buffer has exactly the size for FileBasicInfo;
        // the live borrowed handle remains owned by the caller. On failure
        // no buffer fields are consumed.
        let succeeded = unsafe {
            GetFileInformationByHandleEx(
                handle,
                FileBasicInfo,
                std::ptr::from_mut(&mut basic).cast(),
                u32::try_from(std::mem::size_of::<FILE_BASIC_INFO>())
                    .expect("Windows basic structure size fits DWORD"),
            )
        };
        if succeeded == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: as above, with the correctly typed FileStandardInfo buffer.
        let succeeded = unsafe {
            GetFileInformationByHandleEx(
                handle,
                FileStandardInfo,
                std::ptr::from_mut(&mut standard).cast(),
                u32::try_from(std::mem::size_of::<FILE_STANDARD_INFO>())
                    .expect("Windows standard structure size fits DWORD"),
            )
        };
        if succeeded == 0 {
            return Err(io::Error::last_os_error());
        }
        validate(&basic, &standard)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::io::{Read, Seek, SeekFrom, Write};
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

        #[test]
        fn rejects_each_negative_field_and_nonregular_state_without_narrowing() {
            let basic = FILE_BASIC_INFO {
                CreationTime: i64::MAX,
                LastAccessTime: 2,
                LastWriteTime: 3,
                ChangeTime: 4,
                FileAttributes: 0x20,
            };
            let standard = FILE_STANDARD_INFO {
                AllocationSize: i64::MAX,
                EndOfFile: 0x1_0000_0101,
                NumberOfLinks: 1,
                DeletePending: false,
                Directory: false,
            };
            let info = checked_information(&basic, &standard).unwrap();
            assert_eq!(info.creation_time, i64::MAX as u64);
            assert_eq!(info.allocation_size, i64::MAX as u64);
            assert_eq!(info.end_of_file, 0x1_0000_0101);
            for field in 0..6 {
                let mut invalid_basic = basic;
                let mut invalid_standard = standard;
                match field {
                    0 => invalid_basic.CreationTime = -1,
                    1 => invalid_basic.LastAccessTime = -1,
                    2 => invalid_basic.LastWriteTime = -1,
                    3 => invalid_basic.ChangeTime = -1,
                    4 => invalid_standard.AllocationSize = -1,
                    5 => invalid_standard.EndOfFile = -1,
                    _ => unreachable!(),
                }
                assert_eq!(
                    checked_information(&invalid_basic, &invalid_standard)
                        .unwrap_err()
                        .kind(),
                    io::ErrorKind::InvalidData
                );
            }
            for field in 0..4 {
                let mut invalid_basic = basic;
                let mut invalid_standard = standard;
                match field {
                    0 => invalid_basic.FileAttributes |= FILE_ATTRIBUTE_DIRECTORY,
                    1 => invalid_basic.FileAttributes |= FILE_ATTRIBUTE_REPARSE_POINT,
                    2 => invalid_standard.Directory = true,
                    3 => invalid_standard.DeletePending = true,
                    _ => unreachable!(),
                }
                assert!(checked_information(&invalid_basic, &invalid_standard).is_err());
            }
        }

        #[test]
        fn native_handle_metadata_matches_std_and_preserves_cursor_and_ownership() {
            let directory = std::env::temp_dir().canonicalize().unwrap();
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = directory.join(format!(
                "skate-native-metadata-{}-{nonce}.bin",
                std::process::id()
            ));
            let mut file = std::fs::OpenOptions::new()
                .create_new(true)
                .read(true)
                .write(true)
                .open(&path)
                .unwrap();
            file.write_all(b"native file metadata").unwrap();
            file.flush().unwrap();
            file.seek(SeekFrom::Start(7)).unwrap();
            let before = file.metadata().unwrap();
            let actual = file_information(&file).unwrap();
            assert_eq!(actual.creation_time, before.creation_time());
            assert_eq!(actual.last_access_time, before.last_access_time());
            assert_eq!(actual.last_write_time, before.last_write_time());
            assert_eq!(actual.attributes, before.file_attributes());
            assert_eq!(actual.end_of_file, 20);
            assert!(actual.allocation_size >= actual.end_of_file);
            assert!(actual.change_time > 0);
            assert_eq!(file.stream_position().unwrap(), 7);
            let mut remaining = Vec::new();
            file.read_to_end(&mut remaining).unwrap();
            assert_eq!(remaining, b"file metadata");
            drop(file);
            // Final absolute path is checked against the intended temp folder
            // before removing the one test file.
            assert!(path.canonicalize().unwrap().starts_with(&directory));
            std::fs::remove_file(path).unwrap();
        }

        #[test]
        fn directory_and_device_handles_do_not_return_successful_metadata() {
            let directory = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(0x0200_0000) // FILE_FLAG_BACKUP_SEMANTICS
                .open(std::env::temp_dir())
                .unwrap();
            assert!(file_information(&directory).is_err());
            let device = File::open("NUL").unwrap();
            assert_eq!(
                file_information(&device).unwrap_err().kind(),
                io::ErrorKind::Unsupported
            );
        }

        #[test]
        fn actual_directory_metadata_preserves_all_attributes_and_handle_kind() {
            let parent = std::env::temp_dir().canonicalize().unwrap();
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = parent.join(format!(
                "skate-native-directory-{}-{nonce}",
                std::process::id()
            ));
            std::fs::create_dir(&path).unwrap();
            let original_permissions = std::fs::metadata(&path).unwrap().permissions();
            let mut readonly = original_permissions.clone();
            readonly.set_readonly(true);
            std::fs::set_permissions(&path, readonly).unwrap();
            let directory = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(1)
                .custom_flags(0x0220_0000) // BACKUP_SEMANTICS | OPEN_REPARSE_POINT
                .open(&path)
                .unwrap();
            let before = directory.metadata().unwrap();
            assert_ne!(before.file_attributes() & 1, 0); // Actual extra bit, not just DIRECTORY.
            let actual = directory_information(&directory).unwrap();
            assert_eq!(actual.attributes, before.file_attributes());
            assert_eq!(actual.creation_time, before.creation_time());
            assert_eq!(actual.last_access_time, before.last_access_time());
            assert_eq!(actual.last_write_time, before.last_write_time());
            assert_eq!(actual.end_of_file, before.file_size());
            assert!(actual.change_time > 0);
            assert!(directory.metadata().unwrap().is_dir()); // Borrow did not close it.
            assert!(file_information(&directory).is_err()); // Existing file guard unchanged.
            let regular = File::open(std::env::current_exe().unwrap()).unwrap();
            assert!(directory_information(&regular).is_err());
            assert_eq!(
                directory_information(&File::open("NUL").unwrap())
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::Unsupported
            );

            // Guard/width checks use explicit structure inputs, independently
            // of this host filesystem's often-zero directory allocation/EOF.
            let basic = FILE_BASIC_INFO {
                CreationTime: 1,
                LastAccessTime: 2,
                LastWriteTime: 3,
                ChangeTime: 4,
                FileAttributes: 0x31,
            };
            let standard = FILE_STANDARD_INFO {
                AllocationSize: 0x1_0000_0101,
                EndOfFile: 0x2_0000_0202,
                NumberOfLinks: 1,
                DeletePending: false,
                Directory: true,
            };
            let wide = checked_directory_information(&basic, &standard).unwrap();
            assert_eq!(
                (wide.allocation_size, wide.end_of_file, wide.attributes),
                (0x1_0000_0101, 0x2_0000_0202, 0x31)
            );
            for field in 0..10 {
                let mut b = basic;
                let mut s = standard;
                match field {
                    0 => b.CreationTime = -1,
                    1 => b.LastAccessTime = -1,
                    2 => b.LastWriteTime = -1,
                    3 => b.ChangeTime = -1,
                    4 => s.AllocationSize = -1,
                    5 => s.EndOfFile = -1,
                    6 => s.Directory = false,
                    7 => s.DeletePending = true,
                    8 => b.FileAttributes &= !FILE_ATTRIBUTE_DIRECTORY,
                    _ => b.FileAttributes |= FILE_ATTRIBUTE_REPARSE_POINT,
                }
                assert!(checked_directory_information(&b, &s).is_err());
            }
            drop(directory);
            assert!(path.canonicalize().unwrap().starts_with(&parent));
            std::fs::set_permissions(&path, original_permissions).unwrap();
            std::fs::remove_dir(&path).unwrap();
        }
    }
}
