//! Development CLI output boundary. No compiled-in machine paths.
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn metadata_without_redirect(path: &Path) -> Result<Option<fs::Metadata>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if metadata.file_type().is_symlink() {
        return Err("private output path contains a symbolic link".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err("private output path contains a reparse point".into());
        }
    }
    Ok(Some(metadata))
}

fn ensure_directory(path: &Path) -> Result<()> {
    match metadata_without_redirect(path)? {
        Some(metadata) if metadata.is_dir() => Ok(()),
        Some(_) => Err("private output ancestor is not a directory".into()),
        None => {
            fs::create_dir(path)?;
            if !metadata_without_redirect(path)?.is_some_and(|m| m.is_dir()) {
                return Err("created output directory is not ordinary".into());
            }
            Ok(())
        }
    }
}

pub fn prepare(root: &Path, output: &Path, extension: &str) -> Result<PathBuf> {
    if !metadata_without_redirect(root)?.is_some_and(|m| m.is_dir()) {
        return Err("working directory is not an ordinary workspace directory".into());
    }
    let supplied_root = root.to_path_buf();
    let root = fs::canonicalize(root)?;
    for marker in ["Cargo.toml", ".gitignore", ".git"] {
        if metadata_without_redirect(&root.join(marker))?.is_none() {
            return Err("run this development CLI from the repository workspace root".into());
        }
    }
    if !fs::read_to_string(root.join("Cargo.toml"))?
        .lines()
        .any(|line| line.trim() == "[workspace]")
        || !fs::read_to_string(root.join(".gitignore"))?
            .lines()
            .any(|line| line.trim() == "/private/")
    {
        return Err("workspace root must declare [workspace] and ignore /private/".into());
    }
    if output.extension().is_none_or(|ext| ext != extension)
        || output.components().any(|c| c == Component::ParentDir)
    {
        return Err("invalid private output extension or parent traversal".into());
    }
    let private = root.join("private");
    // Windows canonicalization adds a verbatim prefix. Accept the caller's
    // absolute root spelling too, then reconstruct the checked canonical path.
    let relative = if output.is_absolute() {
        output
            .strip_prefix(&private)
            .or_else(|_| output.strip_prefix(supplied_root.join("private")))
    } else {
        output.strip_prefix("private")
    }
    .map_err(|_| "output must be below this workspace root's ignored private directory")?;
    let parts: Vec<_> = relative.components().collect();
    if parts.is_empty()
        || parts
            .iter()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err("invalid private output components".into());
    }
    for part in &parts {
        let name = part.as_os_str().to_str().ok_or("non-UTF8 output name")?;
        if name.contains([':', '\\', '\0']) || name.ends_with(['.', ' ']) {
            return Err("output names must not contain alternate separators, streams, NUL, or trailing dots/spaces".into());
        }
    }
    ensure_directory(&private)?;
    let mut parent = private;
    for part in &parts[..parts.len() - 1] {
        parent.push(part.as_os_str());
        ensure_directory(&parent)?;
    }
    let parent = fs::canonicalize(parent)?;
    if !parent.starts_with(root.join("private")) {
        return Err("private output resolves outside workspace private directory".into());
    }
    let target = parent.join(parts.last().unwrap().as_os_str());
    if metadata_without_redirect(&target)?.is_some_and(|m| !m.is_file()) {
        return Err("private output already exists and is not an ordinary file".into());
    }
    Ok(target)
}

/// AOT regeneration replaces a directory entry, never truncates an existing
/// inode. A hard-linked prior output therefore cannot modify its other names.
#[allow(dead_code)] // Extraction CLI uses create_new and only needs prepare().
pub fn replace_atomically(target: &Path, bytes: &[u8]) -> Result<()> {
    let parent = target.parent().ok_or("output requires parent")?;
    let name = target
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("invalid output name")?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let temporary = parent.join(format!(".{name}.{}.{nonce}.tmp", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    // Recheck after writing. Rename itself does not follow a replaced symlink.
    if metadata_without_redirect(target)?.is_some_and(|m| !m.is_file()) {
        return Err("refusing to replace a non-file output; temporary file retained".into());
    }
    fs::rename(&temporary, target)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root = std::env::temp_dir().join(format!(
                "skate-private-output-{}-{nonce}",
                std::process::id()
            ));
            fs::create_dir(&root).unwrap();
            fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
            fs::write(root.join(".gitignore"), "/private/\n").unwrap();
            fs::create_dir(root.join(".git")).unwrap();
            Self(root)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn root_private_is_required_without_changing_process_cwd() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        assert!(prepare(root, Path::new("private/cpu/generated.rs"), "rs").is_ok());
        assert!(prepare(root, Path::new("crates/aot/private/generated.rs"), "rs").is_err());
        assert!(prepare(root, Path::new("private/../public/generated.rs"), "rs").is_err());
        assert!(prepare(root, Path::new("private/cpu/generated.bin"), "rs").is_err());
        assert!(
            prepare(
                &root.join("private"),
                Path::new("private/generated.rs"),
                "rs"
            )
            .is_err()
        );
        assert!(prepare(root, Path::new("private/images/game.bin"), "bin").is_ok());
        assert!(prepare(root, &root.join("private/absolute.rs"), "rs").is_ok());
        assert!(prepare(root, Path::new("private/.. /outside/generated.rs"), "rs").is_err());
        assert!(prepare(root, Path::new("private/folder./generated.rs"), "rs").is_err());
        assert!(prepare(root, Path::new("private/nul\0/generated.rs"), "rs").is_err());
        assert!(!root.join("outside").exists());
    }
    #[test]
    fn replacement_preserves_other_hardlinks() {
        let fixture = Fixture::new();
        let target = prepare(&fixture.0, Path::new("private/generated.rs"), "rs").unwrap();
        let original = fixture.0.join("original.txt");
        fs::write(&original, b"preserve original").unwrap();
        fs::hard_link(&original, &target).unwrap();
        replace_atomically(&target, b"new generated source").unwrap();
        assert_eq!(fs::read(original).unwrap(), b"preserve original");
        assert_eq!(fs::read(target).unwrap(), b"new generated source");
    }
    #[cfg(unix)]
    #[test]
    fn rejects_redirects_into_other_private_directories() {
        let fixture = Fixture::new();
        fs::create_dir(fixture.0.join("private")).unwrap();
        let elsewhere = fixture.0.join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, fixture.0.join("private/redirect")).unwrap();
        assert!(prepare(&fixture.0, Path::new("private/redirect/generated.rs"), "rs").is_err());
    }
}
