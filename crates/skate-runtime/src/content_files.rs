//! Synchronous, read-only access to explicitly mounted imported title content.
//! Console arguments and guest structures are taken from original call sites;
//! this is an owned native filesystem adapter, not a host NT ABI passthrough.
use crate::content_cache::{
    CacheError, ContentCacheReadReceipt, ContentCacheReceipt, ContentCacheSnapshot,
    NativeContentCache,
};
use ppc_runtime::{Fault, GuestAddr, Machine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const SUCCESS: u32 = 0;
const INVALID_HANDLE: u32 = 0xc000_0008;
const INVALID_PARAMETER: u32 = 0xc000_000d;
const END_OF_FILE: u32 = 0xc000_0011;
const ACCESS_DENIED: u32 = 0xc000_0022;
const NAME_INVALID: u32 = 0xc000_0033;
const NAME_NOT_FOUND: u32 = 0xc000_0034;
const SHARING_VIOLATION: u32 = 0xc000_0043;
const INSUFFICIENT_RESOURCES: u32 = 0xc000_009a;
const IO_DEVICE_ERROR: u32 = 0xc000_0185;
const FILE_CORRUPT: u32 = 0xc000_0102;
const HANDLE_BASE: u32 = 0x5000_0000;
const HANDLE_END: u32 = 0x6000_0000;
const MAX_HANDLES: usize = 4096;
const MAX_READ: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ContentFileSnapshot {
    pub handle: u32,
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
    pub position: u64,
    pub share_access: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ContentFilesSnapshot {
    pub mounted: bool,
    pub manifest_sha256: Option<String>,
    pub manifest_file_count: usize,
    pub next_handle: u32,
    pub handles: Vec<ContentFileSnapshot>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache: Option<ContentCacheSnapshot>,
}

#[derive(Deserialize)]
struct Manifest {
    schema: u32,
    file_count: usize,
    total_bytes: u64,
    files: Vec<ManifestFile>,
}

#[derive(Clone, Deserialize)]
struct ManifestFile {
    path: String,
    bytes: u64,
    sha256: String,
}

struct Mount {
    root: PathBuf,
    digest: String,
    files: BTreeMap<String, ManifestFile>,
}

struct OpenFile {
    file: File,
    state: ContentFileSnapshot,
}

pub struct NativeContentFiles {
    mount: Option<Mount>,
    handles: Vec<OpenFile>,
    next_handle: u32,
    cache: NativeContentCache,
}

impl Default for NativeContentFiles {
    fn default() -> Self {
        Self {
            mount: None,
            handles: Vec::new(),
            next_handle: HANDLE_BASE,
            cache: NativeContentCache::default(),
        }
    }
}

fn unavailable(target: u32) -> Fault {
    Fault::ServiceUnavailable { target }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn ordinary(path: &Path) -> io::Result<fs::Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        return Err(invalid("title content must not contain symbolic links"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(invalid("title content must not contain reparse points"));
        }
    }
    Ok(metadata)
}

fn portable_path(path: &str) -> bool {
    if !path.is_ascii()
        || path.len() > 1024
        || (path != "default.xex" && !path.starts_with("data/"))
    {
        return false;
    }
    path.split('/').all(|part| {
        let stem = part
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        !part.is_empty()
            && part != "."
            && part != ".."
            && !part.ends_with(['.', ' '])
            && !part.bytes().any(|c| c < 32 || b"\\:*?\"<>|".contains(&c))
            && !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            && !(stem.len() == 4
                && (stem.starts_with("COM") || stem.starts_with("LPT"))
                && matches!(stem.as_bytes()[3], b'1'..=b'9'))
    })
}

fn guest_path(name: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(name).ok()?.replace('\\', "/");
    let (drive, relative) = text.split_once(":/")?;
    if !drive.eq_ignore_ascii_case("game") && !drive.eq_ignore_ascii_case("d") {
        return None;
    }
    // The imported title namespace is ASCII and case-insensitive. Actual host
    // spelling comes exclusively from the manifest, including on Linux.
    let folded = relative.to_ascii_lowercase();
    portable_path(&folded).then_some(folded)
}

fn status_for(error: &io::Error) -> u32 {
    match error.kind() {
        io::ErrorKind::NotFound => NAME_NOT_FOUND,
        io::ErrorKind::PermissionDenied => ACCESS_DENIED,
        io::ErrorKind::InvalidData => FILE_CORRUPT,
        _ => IO_DEVICE_ERROR,
    }
}

fn iosb(machine: &mut Machine, address: u32, status: u32, information: u32) -> Result<u32, Fault> {
    let mut bytes = [0; 8];
    bytes[..4].copy_from_slice(&status.to_be_bytes());
    bytes[4..].copy_from_slice(&information.to_be_bytes());
    machine.memory.write(GuestAddr(address), bytes, 4)?;
    Ok(status)
}

fn disjoint(a: u32, an: usize, b: u32, bn: usize, target: u32) -> Result<(), Fault> {
    if u64::from(a) < u64::from(b) + bn as u64 && u64::from(b) < u64::from(a) + an as u64 {
        return Err(unavailable(target));
    }
    Ok(())
}

impl NativeContentFiles {
    /// Retain the exact mounted import root for an explicitly registered native
    /// capacity policy. Mounting alone never assigns a guest device identity.
    pub(super) fn retain_capacity_root(&self) -> io::Result<(File, PathBuf, String)> {
        let mount = self.mount.as_ref().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotConnected, "title content is not mounted")
        })?;
        for ancestor in mount.root.ancestors() {
            ordinary(ancestor)?;
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // Directory semantics, inspect final reparse object, retain without
            // delete sharing. No data/metadata writes are requested.
            options.share_mode(3).custom_flags(0x0220_0000);
        }
        let directory = options.open(&mount.root)?;
        if !directory.metadata()?.is_dir() || !ordinary(&mount.root)?.is_dir() {
            return Err(invalid(
                "mounted capacity root is not an ordinary directory",
            ));
        }
        let manifest = mount.root.join("import-manifest.json");
        let metadata = ordinary(&manifest)?;
        if !metadata.is_file()
            || metadata.len() > 4 * 1024 * 1024
            || format!("{:x}", Sha256::digest(fs::read(manifest)?)) != mount.digest
        {
            return Err(invalid(
                "mounted import manifest changed before device registration",
            ));
        }
        Ok((directory, mount.root.clone(), mount.digest.clone()))
    }

    /// Mount once, before calls. The manifest is an allowlist, not a path hint.
    /// Bytes are SHA-256 verified through the opened read-only handle on each
    /// open. Mounting does not load or hash the entire multi-gigabyte image.
    pub fn mount(&mut self, root: &Path) -> io::Result<()> {
        if self.mount.is_some() || !self.handles.is_empty() {
            return Err(invalid("title content is already mounted"));
        }
        // Inspect every supplied ancestor before canonicalization hides links.
        for ancestor in root.ancestors() {
            if !ancestor.as_os_str().is_empty() {
                ordinary(ancestor)?;
            }
        }
        let root = root.canonicalize()?;
        if !ordinary(&root)?.is_dir() {
            return Err(invalid("title content root is not a directory"));
        }
        let manifest_path = root.join("import-manifest.json");
        let meta = ordinary(&manifest_path)?;
        if !meta.is_file() || meta.len() > 4 * 1024 * 1024 {
            return Err(invalid("invalid title import manifest"));
        }
        let bytes = fs::read(manifest_path)?;
        let manifest: Manifest = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        if manifest.schema != 1
            || manifest.files.is_empty()
            || manifest.file_count != manifest.files.len()
            || manifest.file_count > 16384
        {
            return Err(invalid("unsupported or inconsistent title manifest"));
        }
        let mut files = BTreeMap::new();
        let mut total = 0_u64;
        for entry in manifest.files {
            if !portable_path(&entry.path)
                || entry.bytes > i64::MAX as u64
                || entry.sha256.len() != 64
                || !entry.sha256.bytes().all(|c| c.is_ascii_hexdigit())
            {
                return Err(invalid("invalid manifest file record"));
            }
            total = total
                .checked_add(entry.bytes)
                .ok_or_else(|| invalid("manifest size overflow"))?;
            if files
                .insert(entry.path.to_ascii_lowercase(), entry)
                .is_some()
            {
                return Err(invalid("ambiguous manifest path"));
            }
        }
        if total != manifest.total_bytes || !files.contains_key("default.xex") {
            return Err(invalid("incomplete title manifest"));
        }
        self.mount = Some(Mount {
            root,
            digest: format!("{:x}", Sha256::digest(bytes)),
            files,
        });
        Ok(())
    }

    pub fn snapshot(&self) -> ContentFilesSnapshot {
        ContentFilesSnapshot {
            mounted: self.mount.is_some(),
            manifest_sha256: self.mount.as_ref().map(|m| m.digest.clone()),
            manifest_file_count: self.mount.as_ref().map_or(0, |m| m.files.len()),
            next_handle: self.next_handle,
            handles: self.handles.iter().map(|h| h.state.clone()).collect(),
            cache: self.cache.snapshot(),
        }
    }

    /// Exact reached console request interpreted as a native content-read cache
    /// policy. Windows retained read handles exclude host writes/replacement;
    /// other platforms need their own content-stability contract before caching.
    pub(super) fn configure_cache(
        &mut self,
        args: [u32; 2],
        target: u32,
    ) -> Result<ContentCacheReceipt, Fault> {
        if !cfg!(windows) {
            return Err(unavailable(target));
        }
        self.cache.configure(args).map_err(|_| unavailable(target))
    }

    pub(super) fn cache_read_receipt(&self) -> Option<&ContentCacheReadReceipt> {
        self.cache.last_read()
    }

    pub fn is_file_handle_namespace(handle: u32) -> bool {
        (HANDLE_BASE..HANDLE_END).contains(&handle)
    }

    pub fn close(&mut self, handle: u32) -> u32 {
        let Some(index) = self.handles.iter().position(|h| h.state.handle == handle) else {
            return INVALID_HANDLE;
        };
        self.handles.remove(index);
        self.cache.close(handle);
        SUCCESS
    }

    fn verified_file(mount: &Mount, entry: &ManifestFile) -> io::Result<File> {
        let mut path = mount.root.clone();
        for component in entry.path.split('/') {
            path.push(component);
            ordinary(&path)?;
        }
        if !path.canonicalize()?.starts_with(&mount.root) || !ordinary(&path)?.is_file() {
            return Err(invalid("title content escaped the mounted root"));
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // Retain this handle for all reads; reject concurrent host writes
            // and replacement while it is open on the primary Windows target.
            options.share_mode(1);
        }
        let mut file = options.open(path)?;
        if !file.metadata()?.is_file() || file.metadata()?.len() != entry.bytes {
            return Err(invalid("title content size differs from import manifest"));
        }
        let mut digest = Sha256::new();
        let mut buffer = [0; 64 * 1024];
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            digest.update(&buffer[..count]);
        }
        if !format!("{:x}", digest.finalize()).eq_ignore_ascii_case(&entry.sha256) {
            return Err(invalid("title content hash differs from import manifest"));
        }
        file.seek(SeekFrom::Start(0))?;
        Ok(file)
    }

    /// NtOpenFile has six console arguments. NtCreateFile supplies the same
    /// open subset through eight registers plus CreateOptions at SP+0x54.
    pub fn service(
        &mut self,
        machine: &mut Machine,
        ordinal: u16,
        args: [u32; 8],
        target: u32,
    ) -> Result<u32, Fault> {
        if !machine.exclusive_single_thread || self.mount.is_none() {
            return Err(unavailable(target));
        }
        match ordinal {
            223 => self.open(
                machine,
                [args[0], args[1], args[2], args[3], args[4], args[5]],
                target,
            ),
            210 => {
                // AllocationSize is irrelevant only when NULL. Supporting
                // creation or allocation hints would require a writable mount.
                if args[4] != 0 || !matches!(args[5], 0 | 0x80) || args[7] != 1 {
                    return Err(unavailable(target));
                }
                let slot = (machine.ctx.gpr[1] as u32)
                    .checked_add(0x54)
                    .ok_or_else(|| unavailable(target))?;
                let options = machine.memory.load_u32(GuestAddr(slot))?;
                self.open(
                    machine,
                    [args[0], args[1], args[2], args[3], args[6], options],
                    target,
                )
            }
            240 => self.read(machine, args, target),
            232 | 247 => self.information(machine, ordinal, args, target),
            _ => Err(unavailable(target)),
        }
    }

    fn open(&mut self, machine: &mut Machine, args: [u32; 6], target: u32) -> Result<u32, Fault> {
        let [output, access, attributes, status_out, share, options] = args;
        // Read-only, buffered, synchronous nonalert title files. Directory,
        // asynchronous, device, no-buffering and delete-on-close forms stop.
        let read_access = 0x8000_0000 | 0x0010_0000 | 0x0002_0000 | 0x80 | 1;
        if access & !read_access != 0
            || access & (0x8000_0000 | 1) == 0
            || access & 0x0010_0000 == 0
            || share & !7 != 0
            || options & !0x60 != 0
            || options & 0x20 == 0
        {
            return Err(unavailable(target));
        }
        machine.memory.validate_range(GuestAddr(output), 4, 4)?;
        machine.memory.validate_range(GuestAddr(status_out), 8, 4)?;
        disjoint(output, 4, status_out, 8, target)?;
        let object = machine.memory.read::<12>(GuestAddr(attributes), 4)?;
        let root = u32::from_be_bytes(object[..4].try_into().unwrap());
        let name_ptr = u32::from_be_bytes(object[4..8].try_into().unwrap());
        let flags = u32::from_be_bytes(object[8..].try_into().unwrap());
        if !matches!(root, 0 | 0xffff_fffd) || flags != 0x40 {
            return Err(unavailable(target));
        }
        let descriptor = machine.memory.read::<8>(GuestAddr(name_ptr), 4)?;
        let length = u16::from_be_bytes(descriptor[..2].try_into().unwrap()) as usize;
        let maximum = u16::from_be_bytes(descriptor[2..4].try_into().unwrap()) as usize;
        let source = u32::from_be_bytes(descriptor[4..].try_into().unwrap());
        if length == 0 || length > 1024 || maximum < length {
            return Err(unavailable(target));
        }
        machine
            .memory
            .validate_range(GuestAddr(source), length, 1)?;
        let mut name = Vec::with_capacity(length);
        for i in 0..length {
            name.push(machine.memory.read::<1>(GuestAddr(source + i as u32), 1)?[0]);
        }
        let Some(path) = guest_path(&name) else {
            return iosb(machine, status_out, NAME_INVALID, 0);
        };
        let mount = self.mount.as_ref().expect("mounted service");
        let Some(entry) = mount.files.get(&path) else {
            return iosb(machine, status_out, NAME_NOT_FOUND, 0);
        };
        if self.handles.iter().any(|h| {
            h.state.path.eq_ignore_ascii_case(&entry.path)
                && (share & 1 == 0 || h.state.share_access & 1 == 0)
        }) {
            return iosb(machine, status_out, SHARING_VIOLATION, 0);
        }
        if self.handles.len() >= MAX_HANDLES || self.next_handle >= HANDLE_END {
            return iosb(machine, status_out, INSUFFICIENT_RESOURCES, 0);
        }
        let file = match Self::verified_file(mount, entry) {
            Ok(file) => file,
            Err(error) => return iosb(machine, status_out, status_for(&error), 0),
        };
        self.handles
            .try_reserve(1)
            .map_err(|_| unavailable(target))?;
        let handle = self.next_handle;
        let state = ContentFileSnapshot {
            handle,
            path: entry.path.clone(),
            bytes: entry.bytes,
            sha256: entry.sha256.to_ascii_lowercase(),
            position: 0,
            share_access: share,
        };
        machine.memory.store_u32(GuestAddr(output), handle)?;
        iosb(machine, status_out, SUCCESS, 1)?; // FILE_OPENED
        self.handles.push(OpenFile { file, state });
        self.next_handle += 4;
        Ok(SUCCESS)
    }

    fn read(&mut self, machine: &mut Machine, args: [u32; 8], target: u32) -> Result<u32, Fault> {
        let [
            handle,
            event,
            apc,
            context,
            status_out,
            output,
            length,
            offset_ptr,
        ] = args;
        if event != 0 || apc != 0 || context != 0 || length as usize > MAX_READ {
            return Err(unavailable(target));
        }
        machine.memory.validate_range(GuestAddr(status_out), 8, 4)?;
        if length != 0 {
            machine
                .memory
                .validate_range(GuestAddr(output), length as usize, 1)?;
            disjoint(output, length as usize, status_out, 8, target)?;
        }
        let offset = if offset_ptr == 0 {
            u64::MAX - 1
        } else {
            machine.memory.load_u64(GuestAddr(offset_ptr))?
        };
        let Some(open) = self.handles.iter_mut().find(|h| h.state.handle == handle) else {
            return iosb(machine, status_out, INVALID_HANDLE, 0);
        };
        let position = if offset == u64::MAX - 1 {
            open.state.position
        } else if offset <= i64::MAX as u64 {
            offset
        } else {
            return iosb(machine, status_out, INVALID_PARAMETER, 0);
        };
        if length == 0 {
            return iosb(machine, status_out, SUCCESS, 0);
        }
        if position >= open.state.bytes {
            return iosb(machine, status_out, END_OF_FILE, 0);
        }
        let count = (u64::from(length).min(open.state.bytes - position)) as usize;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(count)
            .map_err(|_| unavailable(target))?;
        bytes.resize(count, 0);
        let cache_plan = if self.cache.configured() {
            // Cache fills may read whole blocks around the requested range.
            // Retain the original host cursor on success and failure. In
            // particular Windows FileExt::seek_read does change that cursor,
            // so it cannot be substituted as a cursor-preserving operation.
            let mut saved_position = None;
            let prepared = self.cache.prepare_read(
                handle,
                position,
                open.state.bytes,
                length,
                &mut bytes,
                |offset, buffer| {
                    if saved_position.is_none() {
                        saved_position = Some(open.file.stream_position()?);
                    }
                    open.file.seek(SeekFrom::Start(offset))?;
                    open.file.read_exact(buffer)
                },
            );
            if let Some(saved) = saved_position
                && let Err(error) = open.file.seek(SeekFrom::Start(saved))
            {
                return iosb(machine, status_out, status_for(&error), 0);
            }
            match prepared {
                Ok(plan) => Some(plan),
                Err(CacheError::Unavailable) => return Err(unavailable(target)),
                Err(CacheError::Host(error)) => {
                    return iosb(machine, status_out, status_for(&error), 0);
                }
            }
        } else {
            let read_result = open
                .file
                .seek(SeekFrom::Start(position))
                .and_then(|_| open.file.read_exact(&mut bytes));
            if let Err(error) = read_result {
                return iosb(machine, status_out, status_for(&error), 0);
            }
            None
        };
        // Output ranges were validated before host I/O. The adapter's logical
        // cursor changes only after all guest outputs have committed.
        machine.memory.write_slice(GuestAddr(output), &bytes, 1)?;
        iosb(machine, status_out, SUCCESS, count as u32)?;
        open.state.position = position + count as u64;
        if let Some(plan) = cache_plan {
            self.cache.commit_read(plan);
        }
        Ok(SUCCESS)
    }

    fn information(
        &mut self,
        machine: &mut Machine,
        ordinal: u16,
        args: [u32; 8],
        target: u32,
    ) -> Result<u32, Fault> {
        let [handle, status_out, information, length, class, ..] = args;
        // The original seek-to-end wrapper requests the console's 56-byte
        // network-open record. Native metadata comes from the same verified
        // open handle, never from guessed allocation sizes or timestamps.
        // Other classes and all metadata mutation remain unsupported.
        let size = match (ordinal, class) {
            (232 | 247, 14) => 8,
            (232, 17) => 4,
            (232, 34) => 56,
            _ => return Err(unavailable(target)),
        };
        if length != size {
            return Err(unavailable(target));
        }
        machine.memory.validate_range(GuestAddr(status_out), 8, 4)?;
        machine
            .memory
            .validate_range(GuestAddr(information), size as usize, 4)?;
        disjoint(status_out, 8, information, size as usize, target)?;
        let Some(open) = self.handles.iter_mut().find(|h| h.state.handle == handle) else {
            return iosb(machine, status_out, INVALID_HANDLE, 0);
        };
        if ordinal == 247 {
            let position = u64::from_be_bytes(machine.memory.read::<8>(GuestAddr(information), 4)?);
            if position > i64::MAX as u64 {
                return iosb(machine, status_out, INVALID_PARAMETER, 0);
            }
            iosb(machine, status_out, SUCCESS, 0)?;
            open.state.position = position;
        } else {
            match class {
                14 => machine.memory.write(
                    GuestAddr(information),
                    open.state.position.to_be_bytes(),
                    4,
                )?,
                17 => machine.memory.store_u32(GuestAddr(information), 0)?,
                34 => {
                    let metadata = match native_platform::file_information(&open.file) {
                        Ok(metadata) => metadata,
                        Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                            return Err(unavailable(target));
                        }
                        Err(error) => {
                            return iosb(machine, status_out, status_for(&error), 0);
                        }
                    };
                    // Windows sharing excludes content changes while this
                    // handle lives. Check the verified size anyway; future
                    // platform adapters must preserve this identity contract.
                    if metadata.end_of_file != open.state.bytes {
                        return iosb(machine, status_out, FILE_CORRUPT, 0);
                    }
                    let mut bytes = [0_u8; 56];
                    for (index, value) in [
                        metadata.creation_time,
                        metadata.last_access_time,
                        metadata.last_write_time,
                        metadata.change_time,
                        metadata.allocation_size,
                        metadata.end_of_file,
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        bytes[index * 8..index * 8 + 8].copy_from_slice(&value.to_be_bytes());
                    }
                    bytes[48..52].copy_from_slice(&metadata.attributes.to_be_bytes());
                    machine.memory.write(GuestAddr(information), bytes, 4)?;
                }
                _ => unreachable!("information class validated before output"),
            }
            iosb(machine, status_out, SUCCESS, size)?;
        }
        Ok(SUCCESS)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    const CONTENT: &[u8] = b"original title bytes";
    const TARGET: u32 = 0x82d0_87ec;

    pub(crate) struct Fixture {
        pub root: PathBuf,
        temporary_root: PathBuf,
        pub machine: Machine,
        pub files: NativeContentFiles,
    }

    impl Fixture {
        pub(crate) fn new() -> Self {
            Self::with_content(CONTENT)
        }

        fn with_content(content: &[u8]) -> Self {
            let temporary_root = std::env::temp_dir().canonicalize().unwrap();
            let tick = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root = temporary_root.join(format!(
                "skate-native-files-{}-{tick}-{}",
                std::process::id(),
                SERIAL.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&root).unwrap();
            fs::create_dir(root.join("data")).unwrap();
            fs::write(root.join("data/Packet.BIN"), content).unwrap();
            fs::write(root.join("default.xex"), b"fixture xex").unwrap();
            let manifest = serde_json::json!({"schema":1,"file_count":2,"total_bytes":content.len()+11,"files":[
                {"path":"default.xex","bytes":11,"sha256":format!("{:x}",Sha256::digest(b"fixture xex"))},
                {"path":"data/Packet.BIN","bytes":content.len(),"sha256":format!("{:x}",Sha256::digest(content))}
            ]});
            fs::write(
                root.join("import-manifest.json"),
                serde_json::to_vec(&manifest).unwrap(),
            )
            .unwrap();
            let mut machine = Machine::default();
            machine.exclusive_single_thread = true;
            machine
                .memory
                .map(GuestAddr(0x1000), vec![0xa5; 0x1000])
                .unwrap();
            let mut files = NativeContentFiles::default();
            files.mount(&root).unwrap();
            let mut fixture = Self {
                root,
                temporary_root,
                machine,
                files,
            };
            fixture.name(b"GAME:\\DATA\\packet.bin");
            fixture
        }

        pub(crate) fn name(&mut self, name: &[u8]) {
            self.machine
                .memory
                .write_slice(GuestAddr(0x1100), name, 1)
                .unwrap();
            self.machine
                .memory
                .write(
                    GuestAddr(0x1030),
                    [
                        ((name.len() >> 8) & 255) as u8,
                        name.len() as u8,
                        ((name.len() >> 8) & 255) as u8,
                        name.len() as u8,
                        0,
                        0,
                        0x11,
                        0,
                    ],
                    4,
                )
                .unwrap();
            for (address, value) in [(0x1020, 0xffff_fffd), (0x1024, 0x1030), (0x1028, 0x40)] {
                self.machine
                    .memory
                    .store_u32(GuestAddr(address), value)
                    .unwrap();
            }
        }

        fn open(&mut self) -> u32 {
            assert_eq!(
                self.files
                    .service(
                        &mut self.machine,
                        223,
                        [0x1000, 0x0010_0001, 0x1020, 0x1010, 1, 0x60, 0, 0],
                        TARGET
                    )
                    .unwrap(),
                SUCCESS
            );
            self.machine.memory.load_u32(GuestAddr(0x1000)).unwrap()
        }

        fn read(&mut self, handle: u32, length: u32, offset: Option<u64>) -> u32 {
            if let Some(value) = offset {
                self.machine
                    .memory
                    .store_u64(GuestAddr(0x1200), value)
                    .unwrap();
            }
            self.files
                .service(
                    &mut self.machine,
                    240,
                    [
                        handle,
                        0,
                        0,
                        0,
                        0x1010,
                        0x1300,
                        length,
                        if offset.is_some() { 0x1200 } else { 0 },
                    ],
                    TARGET,
                )
                .unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            self.files.handles.clear(); // Release Windows read-share handles first.
            if let Ok(path) = self.root.canonicalize() {
                assert!(path.starts_with(&self.temporary_root));
                assert!(
                    path.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with("skate-native-files-")
                );
                fs::remove_dir_all(path).unwrap();
            }
        }
    }

    #[test]
    fn unconfigured_cache_is_absent_from_existing_snapshot_schema() {
        let f = Fixture::new();
        let snapshot = serde_json::to_value(f.files.snapshot()).unwrap();
        assert!(snapshot.get("cache").is_none());
        assert_eq!(snapshot.as_object().unwrap().len(), 5);
    }

    #[cfg(windows)]
    #[test]
    fn native_cache_configuration_and_hits_preserve_host_cursor_and_guest_seek_semantics() {
        let mut f = Fixture::new();
        let handle = f.open();
        f.files.handles[0].file.seek(SeekFrom::Start(7)).unwrap();
        let before = f.files.snapshot();
        let receipt = f.files.configure_cache([0, 256], TARGET).unwrap();
        assert_eq!(receipt.payload_capacity_bytes, 1_048_576);
        assert_eq!(before.handles, f.files.snapshot().handles);
        assert_eq!(f.files.handles[0].file.stream_position().unwrap(), 7);
        assert_eq!(f.read(handle, 5, Some(9)), SUCCESS);
        assert_eq!(
            f.machine.memory.read::<5>(GuestAddr(0x1300), 1).unwrap(),
            *b"title"
        );
        assert_eq!(f.files.snapshot().handles[0].position, 14);
        assert_eq!(f.files.handles[0].file.stream_position().unwrap(), 7);
        let first = f.files.cache_read_receipt().unwrap().clone();
        assert_eq!(
            (
                first.sequence,
                first.hit_blocks,
                first.miss_blocks,
                first.host_read_bytes
            ),
            (1, 0, 1, CONTENT.len() as u64)
        );
        assert_eq!(f.read(handle, 5, Some(9)), SUCCESS);
        assert_eq!(f.files.handles[0].file.stream_position().unwrap(), 7);
        let hit = f.files.cache_read_receipt().unwrap();
        assert_eq!(
            (
                hit.sequence,
                hit.hit_blocks,
                hit.miss_blocks,
                hit.host_read_bytes
            ),
            (2, 1, 0, 0)
        );
        assert_eq!(f.read(handle, 50, None), SUCCESS);
        assert_eq!(
            f.machine.memory.load_u32(GuestAddr(0x1014)).unwrap(),
            (CONTENT.len() - 14) as u32
        );
        let receipt = f.files.cache_read_receipt().unwrap().clone();
        assert_eq!(receipt.requested_bytes, 50);
        assert_eq!(receipt.read_bytes, CONTENT.len() - 14);
        assert_eq!(receipt.host_read_bytes, 0);
        assert_eq!(f.files.snapshot().handles[0].position, CONTENT.len() as u64);
        assert_eq!(f.read(handle, 1, None), END_OF_FILE);
        assert_eq!(f.files.cache_read_receipt(), Some(&receipt));
        assert_eq!(f.read(handle, 0, Some(0)), SUCCESS);
        assert_eq!(f.files.cache_read_receipt(), Some(&receipt));
        assert_eq!(f.files.snapshot().handles[0].position, CONTENT.len() as u64);
        assert_eq!(f.files.handles[0].file.stream_position().unwrap(), 7);
    }

    #[cfg(windows)]
    #[test]
    fn cache_rejects_bad_outputs_and_host_eof_without_publishing_partial_state() {
        let data: Vec<u8> = (0..8209).map(|i| (i * 29 + i / 13) as u8).collect();
        let mut f = Fixture::with_content(&data);
        let handle = f.open();
        f.files.configure_cache([0, 256], TARGET).unwrap();
        assert_eq!(f.read(handle, 16, Some(0)), SUCCESS);
        f.files.handles[0].file.seek(SeekFrom::Start(73)).unwrap();
        let snapshot = f.files.snapshot();
        let output = f.machine.memory.read::<32>(GuestAddr(0x1300), 1).unwrap();
        assert!(
            f.files
                .service(
                    &mut f.machine,
                    240,
                    [handle, 0, 0, 0, 0x1010, 0x1fff, 32, 0],
                    TARGET
                )
                .is_err()
        );
        assert_eq!(f.files.snapshot(), snapshot);
        assert_eq!(f.files.handles[0].file.stream_position().unwrap(), 73);
        assert_eq!(
            f.machine.memory.read::<32>(GuestAddr(0x1300), 1).unwrap(),
            output
        );

        // Inject a mismatched verified length to force a real short host read
        // at the final page without weakening production Windows share rules.
        f.files.handles[0].state.bytes += 32;
        let snapshot = f.files.snapshot();
        assert_eq!(f.read(handle, 16, Some(8192)), IO_DEVICE_ERROR);
        assert_eq!(f.files.snapshot(), snapshot);
        assert_eq!(f.files.handles[0].file.stream_position().unwrap(), 73);
        assert_eq!(
            f.machine.memory.read::<32>(GuestAddr(0x1300), 1).unwrap(),
            output
        );
        assert_eq!(f.machine.memory.load_u32(GuestAddr(0x1014)).unwrap(), 0);
    }

    #[cfg(windows)]
    #[test]
    fn real_file_cache_crosses_pages_and_drops_closed_handle_blocks() {
        let data: Vec<u8> = (0..8209).map(|i| (i * 29 + i / 13) as u8).collect();
        let mut f = Fixture::with_content(&data);
        // The native policy is valid before a mount, without inventing reads.
        let mut files = NativeContentFiles::default();
        files.configure_cache([0, 256], TARGET).unwrap();
        assert!(!files.snapshot().mounted);
        files.mount(&f.root).unwrap();
        f.files = files;
        let handle = f.open();
        f.machine
            .memory
            .map(GuestAddr(0x10000), vec![0xa5; 9000])
            .unwrap();
        f.machine.memory.store_u64(GuestAddr(0x1200), 4093).unwrap();
        let args = [handle, 0, 0, 0, 0x1010, 0x10000, 5000, 0x1200];
        assert_eq!(
            f.files.service(&mut f.machine, 240, args, TARGET).unwrap(),
            SUCCESS
        );
        assert_eq!(f.machine.memory.load_u32(GuestAddr(0x1014)).unwrap(), 4116);
        assert_eq!(
            f.machine
                .memory
                .read::<4116>(GuestAddr(0x10000), 1)
                .unwrap()
                .as_slice(),
            &data[4093..]
        );
        assert_eq!(f.files.cache_read_receipt().unwrap().miss_blocks, 3);
        assert_eq!(
            f.files.service(&mut f.machine, 240, args, TARGET).unwrap(),
            SUCCESS
        );
        assert_eq!(f.files.cache_read_receipt().unwrap().host_read_bytes, 0);
        assert_eq!(f.files.cache_read_receipt().unwrap().hit_blocks, 3);
        assert_eq!(f.files.close(handle), SUCCESS);
        assert_eq!(f.files.snapshot().cache.unwrap().resident_blocks, 0);
        let reopened = f.open();
        assert_ne!(reopened, handle);
        assert_eq!(f.read(reopened, 16, Some(0)), SUCCESS);
        assert_eq!(f.files.cache_read_receipt().unwrap().miss_blocks, 1);
        assert_eq!(f.files.cache_read_receipt().unwrap().handle, reopened);
    }

    #[test]
    fn real_read_seek_short_read_eof_and_close_preserve_file_bytes() {
        let mut f = Fixture::new();
        let h = f.open();
        assert_eq!(f.machine.memory.load_u32(GuestAddr(0x1014)).unwrap(), 1);
        assert_eq!(f.read(h, 8, None), SUCCESS);
        assert_eq!(
            f.machine.memory.read::<8>(GuestAddr(0x1300), 1).unwrap(),
            *b"original"
        );
        assert_eq!(f.files.snapshot().handles[0].position, 8);
        assert_eq!(f.read(h, 6, Some(9)), SUCCESS);
        assert_eq!(
            f.machine.memory.read::<6>(GuestAddr(0x1300), 1).unwrap(),
            *b"title "
        );
        assert_eq!(
            f.files
                .service(
                    &mut f.machine,
                    232,
                    [h, 0x1010, 0x1210, 8, 14, 0, 0, 0],
                    TARGET
                )
                .unwrap(),
            SUCCESS
        );
        assert_eq!(f.machine.memory.load_u64(GuestAddr(0x1210)).unwrap(), 15);
        f.machine
            .memory
            .store_u64(GuestAddr(0x1210), CONTENT.len() as u64 - 2)
            .unwrap();
        assert_eq!(
            f.files
                .service(
                    &mut f.machine,
                    247,
                    [h, 0x1010, 0x1210, 8, 14, 0, 0, 0],
                    TARGET
                )
                .unwrap(),
            SUCCESS
        );
        assert_eq!(f.read(h, 12, Some(u64::MAX - 1)), SUCCESS);
        assert_eq!(f.machine.memory.load_u32(GuestAddr(0x1014)).unwrap(), 2);
        assert_eq!(
            f.machine.memory.read::<2>(GuestAddr(0x1300), 1).unwrap(),
            *b"es"
        );
        assert_eq!(f.read(h, 1, None), END_OF_FILE);
        assert_eq!(f.machine.memory.load_u32(GuestAddr(0x1014)).unwrap(), 0);
        assert_eq!(f.read(h, 0, None), SUCCESS);
        assert_eq!(f.read(h, 1, Some(u64::MAX)), INVALID_PARAMETER);
        assert_eq!(f.files.close(h), SUCCESS);
        assert_eq!(f.files.close(h), INVALID_HANDLE);
        assert_eq!(f.read(h, 1, None), INVALID_HANDLE);
        assert_eq!(fs::read(f.root.join("data/Packet.BIN")).unwrap(), CONTENT);
    }

    #[cfg(windows)]
    #[test]
    fn network_information_uses_real_handle_metadata_and_preserves_file_position() {
        let mut f = Fixture::new();
        let h = f.open();
        assert_eq!(f.read(h, 8, None), SUCCESS);
        let expected = native_platform::file_information(&f.files.handles[0].file).unwrap();
        let before = f.files.snapshot();
        // Four-byte alignment is the console ABI, even though host Windows
        // uses eight-byte structure alignment. No host struct is cast to guest.
        assert_eq!(
            f.files
                .service(
                    &mut f.machine,
                    232,
                    [h, 0x1010, 0x1204, 56, 34, 0, 0, 0],
                    TARGET,
                )
                .unwrap(),
            SUCCESS
        );
        let output = f.machine.memory.read::<64>(GuestAddr(0x1200), 1).unwrap();
        assert_eq!(&output[..4], &[0xa5; 4]);
        assert_eq!(&output[60..], &[0xa5; 4]);
        let values: Vec<u64> = output[4..52]
            .as_chunks::<8>()
            .0
            .iter()
            .map(|value| u64::from_be_bytes(*value))
            .collect();
        assert_eq!(
            values,
            [
                expected.creation_time,
                expected.last_access_time,
                expected.last_write_time,
                expected.change_time,
                expected.allocation_size,
                CONTENT.len() as u64,
            ]
        );
        assert_eq!(&output[52..56], &expected.attributes.to_be_bytes());
        assert_eq!(&output[56..60], &[0; 4]); // Reserved field only.
        assert_eq!(
            f.machine.memory.read::<8>(GuestAddr(0x1010), 4).unwrap(),
            [0, 0, 0, 0, 0, 0, 0, 56]
        );
        assert_eq!(f.files.snapshot(), before);
        assert_eq!(f.read(h, 6, None), SUCCESS);
        assert_eq!(
            f.machine.memory.read::<6>(GuestAddr(0x1300), 1).unwrap(),
            *b" title"
        );
    }

    #[test]
    fn network_information_invalid_ranges_classes_and_handles_never_publish_metadata() {
        let mut f = Fixture::new();
        let h = f.open();
        let before = f.files.snapshot();
        let memory = f.machine.memory.read::<4096>(GuestAddr(0x1000), 1).unwrap();
        for (ordinal, status, output, length, class) in [
            (232, 0x1010, 0x1200, 55, 34),
            (232, 0x1010, 0x1200, 57, 34),
            (232, 0x1010, 0x1201, 56, 34),
            (232, 0x1010, 0x1fd0, 56, 34),
            (232, 0x1011, 0x1200, 56, 34),
            (232, 0x3000, 0x1200, 56, 34),
            (232, 0x1010, 0x1014, 56, 34),
            (247, 0x1010, 0x1200, 56, 34),
            (232, 0x1010, 0x1200, 56, 35),
        ] {
            assert!(
                f.files
                    .service(
                        &mut f.machine,
                        ordinal,
                        [h, status, output, length, class, 0, 0, 0],
                        TARGET,
                    )
                    .is_err()
            );
            assert_eq!(f.files.snapshot(), before);
            assert_eq!(
                f.machine.memory.read::<4096>(GuestAddr(0x1000), 1).unwrap(),
                memory
            );
        }
        assert_eq!(f.files.close(h), SUCCESS);
        assert_eq!(
            f.files
                .service(
                    &mut f.machine,
                    232,
                    [h, 0x1010, 0x1200, 56, 34, 0, 0, 0],
                    TARGET,
                )
                .unwrap(),
            INVALID_HANDLE
        );
        assert_eq!(
            f.machine.memory.read::<56>(GuestAddr(0x1200), 4).unwrap(),
            [0xa5; 56]
        );
        assert_eq!(
            f.machine.memory.load_u32(GuestAddr(0x1010)).unwrap(),
            INVALID_HANDLE
        );
        assert_eq!(f.machine.memory.load_u32(GuestAddr(0x1014)).unwrap(), 0);
    }

    #[cfg(windows)]
    #[test]
    fn network_information_rejects_size_drift_before_metadata_output() {
        let mut f = Fixture::new();
        let h = f.open();
        // Windows excludes writes/replacement on the live verified handle.
        // Inject only a stale expected length to test the identity guard.
        f.files.handles[0].state.bytes += 1;
        let before = f.files.snapshot();
        assert_eq!(
            f.files
                .service(
                    &mut f.machine,
                    232,
                    [h, 0x1010, 0x1200, 56, 34, 0, 0, 0],
                    TARGET,
                )
                .unwrap(),
            FILE_CORRUPT
        );
        assert_eq!(f.files.snapshot(), before);
        assert_eq!(
            f.machine.memory.read::<56>(GuestAddr(0x1200), 4).unwrap(),
            [0xa5; 56]
        );
        assert_eq!(
            f.machine.memory.load_u32(GuestAddr(0x1010)).unwrap(),
            FILE_CORRUPT
        );
        assert_eq!(f.machine.memory.load_u32(GuestAddr(0x1014)).unwrap(), 0);
    }

    #[cfg(not(windows))]
    #[test]
    fn network_information_is_explicitly_unavailable_without_native_adapter() {
        let mut f = Fixture::new();
        let h = f.open();
        let before = f.files.snapshot();
        let memory = f.machine.memory.read::<4096>(GuestAddr(0x1000), 1).unwrap();
        assert_eq!(
            f.files.service(
                &mut f.machine,
                232,
                [h, 0x1010, 0x1200, 56, 34, 0, 0, 0],
                TARGET,
            ),
            Err(unavailable(TARGET))
        );
        assert_eq!(f.files.snapshot(), before);
        assert_eq!(
            f.machine.memory.read::<4096>(GuestAddr(0x1000), 1).unwrap(),
            memory
        );
    }

    #[test]
    fn buffering_and_sequential_flags_are_rejected_before_handle_or_output_changes() {
        let mut f = Fixture::new();
        let snapshot = f.files.snapshot();
        let outputs = f.machine.memory.read::<32>(GuestAddr(0x1000), 1).unwrap();
        // 0x08 means NO_INTERMEDIATE_BUFFERING, requiring unimplemented
        // alignment/cache semantics. 0x04 is SEQUENTIAL_ONLY and is also
        // outside this deliberately narrow supported option set.
        for options in [0x68, 0x64] {
            assert!(
                f.files
                    .service(
                        &mut f.machine,
                        223,
                        [0x1000, 0x100001, 0x1020, 0x1010, 1, options, 0, 0],
                        TARGET,
                    )
                    .is_err()
            );
            assert_eq!(f.files.snapshot(), snapshot);
            assert_eq!(
                f.machine.memory.read::<32>(GuestAddr(0x1000), 1).unwrap(),
                outputs
            );
        }
        let handle = f.open();
        assert_eq!(handle, HANDLE_BASE);
        assert_eq!(f.read(handle, 8, None), SUCCESS);
        assert_eq!(
            f.machine.memory.read::<8>(GuestAddr(0x1300), 1).unwrap(),
            *b"original"
        );
    }

    #[test]
    fn invalid_output_ranges_and_aliases_leave_cursor_and_outputs_unchanged() {
        let mut f = Fixture::new();
        let h = f.open();
        let snapshot = f.files.snapshot();
        let before = f.machine.memory.read::<32>(GuestAddr(0x1000), 1).unwrap();
        for (iosb, buffer, length) in [
            (0x3000, 0x1300, 8),
            (0x1010, 0x1ffc, 8),
            (0x1010, 0x1014, 8),
        ] {
            assert!(
                f.files
                    .service(
                        &mut f.machine,
                        240,
                        [h, 0, 0, 0, iosb, buffer, length, 0],
                        TARGET
                    )
                    .is_err()
            );
            assert_eq!(f.files.snapshot(), snapshot);
            assert_eq!(
                f.machine.memory.read::<32>(GuestAddr(0x1000), 1).unwrap(),
                before
            );
        }
        assert_eq!(f.read(h, 8, None), SUCCESS);
        assert_eq!(
            f.machine.memory.read::<8>(GuestAddr(0x1300), 1).unwrap(),
            *b"original"
        );
    }

    #[test]
    fn unsupported_async_write_and_directory_forms_fail_without_success_or_mutation() {
        let mut f = Fixture::new();
        let h = f.open();
        let before = f.files.snapshot();
        for index in [1, 2, 3] {
            let mut args = [h, 0, 0, 0, 0x1010, 0x1300, 8, 0];
            args[index] = 4;
            assert!(f.files.service(&mut f.machine, 240, args, TARGET).is_err());
        }
        for (access, options) in [
            (0xc010_0000, 0x60),
            (0x100001, 0x21),
            (0x100001, 0x40),
            (0x100001, 0x4020),
            (0x100001, 0x22),
        ] {
            assert!(
                f.files
                    .service(
                        &mut f.machine,
                        223,
                        [0x1000, access, 0x1020, 0x1010, 1, options, 0, 0],
                        TARGET
                    )
                    .is_err()
            );
        }
        assert!(
            f.files
                .service(
                    &mut f.machine,
                    247,
                    [h, 0x1010, 0x1210, 8, 20, 0, 0, 0],
                    TARGET
                )
                .is_err()
        );
        assert!(
            f.files
                .service(
                    &mut f.machine,
                    241,
                    [h, 0, 0, 0, 0x1010, 0x1300, 8, 0],
                    TARGET
                )
                .is_err()
        );
        assert_eq!(f.files.snapshot(), before);
    }

    #[test]
    fn paths_are_manifest_only_and_do_not_traverse_host_namespaces() {
        let mut f = Fixture::new();
        for name in [
            b"C:\\Windows\\system.ini".as_slice(),
            b"game:\\data\\..\\default.xex",
            b"game:\\data\\CON",
            b"game:\\data\\a:secret",
            b"game:\\data\\Packet.BIN.",
            b"game:\\\\data\\Packet.BIN",
            b"game:\\data\\Packet.BIN\0ignored",
        ] {
            f.name(name);
            assert_eq!(
                f.files
                    .service(
                        &mut f.machine,
                        223,
                        [0x1000, 0x100001, 0x1020, 0x1010, 1, 0x60, 0, 0],
                        TARGET
                    )
                    .unwrap(),
                NAME_INVALID
            );
            assert_eq!(
                f.machine.memory.load_u32(GuestAddr(0x1000)).unwrap(),
                0xa5a5_a5a5
            );
            assert!(f.files.snapshot().handles.is_empty());
        }
        f.name(b"game:\\data\\missing.bin");
        assert_eq!(
            f.files
                .service(
                    &mut f.machine,
                    223,
                    [0x1000, 0x100001, 0x1020, 0x1010, 1, 0x60, 0, 0],
                    TARGET
                )
                .unwrap(),
            NAME_NOT_FOUND
        );
        f.name(b"d:\\data\\packet.bin");
        let h = f.open();
        assert_eq!(f.files.snapshot().handles[0].path, "data/Packet.BIN");
        assert_eq!(f.files.close(h), SUCCESS);
    }

    #[test]
    fn manifest_digest_mismatch_and_missing_host_file_never_produce_handles() {
        let mut f = Fixture::new();
        fs::write(f.root.join("data/Packet.BIN"), b"modified title bytes").unwrap();
        assert_eq!(
            f.files
                .service(
                    &mut f.machine,
                    223,
                    [0x1000, 0x100001, 0x1020, 0x1010, 1, 0x60, 0, 0],
                    TARGET
                )
                .unwrap(),
            FILE_CORRUPT
        );
        assert!(f.files.snapshot().handles.is_empty());
        fs::remove_file(f.root.join("data/Packet.BIN")).unwrap();
        assert_eq!(
            f.files
                .service(
                    &mut f.machine,
                    223,
                    [0x1000, 0x100001, 0x1020, 0x1010, 1, 0x60, 0, 0],
                    TARGET
                )
                .unwrap(),
            NAME_NOT_FOUND
        );
        assert_eq!(
            f.machine.memory.load_u32(GuestAddr(0x1000)).unwrap(),
            0xa5a5_a5a5
        );
    }

    #[test]
    fn sharing_and_opaque_handle_lifetimes_are_enforced_without_reuse() {
        let mut f = Fixture::new();
        let h = f.open();
        assert_eq!(
            f.files
                .service(
                    &mut f.machine,
                    223,
                    [0x1000, 0x100001, 0x1020, 0x1010, 0, 0x60, 0, 0],
                    TARGET
                )
                .unwrap(),
            SHARING_VIOLATION
        );
        assert_eq!(f.files.close(h), SUCCESS);
        let second = f.open();
        assert_ne!(h, second);
        assert_eq!(f.files.close(h), INVALID_HANDLE);
        f.files.next_handle = HANDLE_END;
        assert_eq!(
            f.files
                .service(
                    &mut f.machine,
                    223,
                    [0x1000, 0x100001, 0x1020, 0x1010, 1, 0x60, 0, 0],
                    TARGET
                )
                .unwrap(),
            INSUFFICIENT_RESOURCES
        );
        assert_eq!(f.files.snapshot().handles.len(), 1);
    }

    #[test]
    fn create_open_subset_uses_ninth_stack_argument_and_never_creates_content() {
        let mut f = Fixture::new();
        f.machine.ctx.gpr[1] = 0x1800;
        f.machine.memory.store_u32(GuestAddr(0x1854), 0x60).unwrap();
        assert_eq!(
            f.files
                .service(
                    &mut f.machine,
                    210,
                    [0x1000, 0x100001, 0x1020, 0x1010, 0, 0x80, 1, 1],
                    TARGET
                )
                .unwrap(),
            SUCCESS
        );
        let snapshot = f.files.snapshot();
        f.machine.memory.store_u32(GuestAddr(0x1854), 0x21).unwrap();
        assert!(
            f.files
                .service(
                    &mut f.machine,
                    210,
                    [0x1000, 0x100001, 0x1020, 0x1010, 0, 0x80, 1, 1],
                    TARGET
                )
                .is_err()
        );
        assert!(
            f.files
                .service(
                    &mut f.machine,
                    210,
                    [0x1000, 0x100001, 0x1020, 0x1010, 0, 0x80, 1, 2],
                    TARGET
                )
                .is_err()
        );
        assert_eq!(f.files.snapshot(), snapshot);
    }

    #[test]
    fn malformed_manifest_and_remount_are_rejected_before_exposing_files() {
        let mut f = Fixture::new();
        assert!(f.files.mount(&f.root).is_err());
        let original = fs::read(f.root.join("import-manifest.json")).unwrap();
        for variant in 0..5 {
            let mut manifest: serde_json::Value = serde_json::from_slice(&original).unwrap();
            match variant {
                0 => manifest["files"][1]["path"] = "data/../default.xex".into(),
                1 => manifest["files"][1]["path"] = "DEFAULT.XEX".into(),
                2 => manifest["total_bytes"] = 0.into(),
                3 => manifest["files"][1]["sha256"] = "not a digest".into(),
                _ => manifest["schema"] = 2.into(),
            }
            fs::write(
                f.root.join("import-manifest.json"),
                serde_json::to_vec(&manifest).unwrap(),
            )
            .unwrap();
            let mut files = NativeContentFiles::default();
            assert!(files.mount(&f.root).is_err());
            assert!(!files.snapshot().mounted);
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_content_is_rejected_even_when_its_bytes_match() {
        let mut f = Fixture::new();
        let file = f.root.join("data/Packet.BIN");
        fs::remove_file(&file).unwrap();
        fs::write(f.root.join("outside.bin"), CONTENT).unwrap();
        std::os::unix::fs::symlink(f.root.join("outside.bin"), &file).unwrap();
        assert_eq!(
            f.files
                .service(
                    &mut f.machine,
                    223,
                    [0x1000, 0x100001, 0x1020, 0x1010, 1, 0x60, 0, 0],
                    TARGET
                )
                .unwrap(),
            FILE_CORRUPT
        );
        assert!(f.files.snapshot().handles.is_empty());
    }
}
