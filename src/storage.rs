use anyhow::{Context, Result, bail};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// Read a small local text file after checking its type and size.
///
/// Symbolic links are refused so a planted link cannot redirect preference,
/// workspace, or history reads to another file.
pub fn read_limited_string(path: &Path, max_bytes: u64, label: &str) -> Result<String> {
    let metadata = fs::symlink_metadata(path)
        .with_context(|| format!("reading {label} metadata {}", path.display()))?;
    if metadata.file_type().is_symlink() {
        bail!(
            "refusing to read {label} {} because it is a symbolic link",
            path.display()
        );
    }
    if !metadata.is_file() {
        bail!("{label} {} is not a regular file", path.display());
    }
    if metadata.len() > max_bytes {
        bail!(
            "{label} {} exceeds the {} KiB size limit",
            path.display(),
            max_bytes / 1024
        );
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = options
        .open(path)
        .with_context(|| format!("opening {label} {}", path.display()))?;
    let mut source = String::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_string(&mut source)
        .with_context(|| format!("reading {label} {}", path.display()))?;
    if source.len() as u64 > max_bytes {
        bail!(
            "{label} {} exceeds the {} KiB size limit",
            path.display(),
            max_bytes / 1024
        );
    }
    Ok(source)
}

/// Atomically replace a user-private file with `text`.
///
/// On Unix the file is created with mode 0600 inside a newly created 0700
/// directory. The temporary file is opened with `create_new` so a pre-planted
/// link cannot redirect the write.
pub fn write_private_atomic(path: &Path, text: &str) -> Result<()> {
    let parent = path.parent().context("path has no parent directory")?;
    create_private_dir(parent)?;
    let temp = temp_path(path);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&temp)
        .with_context(|| format!("creating temporary file {}", temp.display()))?;
    if let Err(error) = file
        .write_all(text.as_bytes())
        .and_then(|_| file.sync_all())
    {
        drop(file);
        let _ = fs::remove_file(&temp);
        return Err(error).with_context(|| format!("writing {}", temp.display()));
    }
    drop(file);
    // Windows cannot rename over an existing file. Remove the old name first.
    #[cfg(windows)]
    if path.exists()
        && let Err(error) = fs::remove_file(path)
    {
        let _ = fs::remove_file(&temp);
        return Err(error).with_context(|| format!("replacing {}", path.display()));
    }
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(error).with_context(|| format!("installing {}", path.display()));
    }
    Ok(())
}

/// Append bytes to a user-private regular file.
pub fn append_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("path has no parent directory")?;
    create_private_dir(parent)?;
    if let Ok(metadata) = fs::symlink_metadata(path) {
        if metadata.file_type().is_symlink() {
            bail!(
                "refusing to append through symbolic link {}",
                path.display()
            );
        }
        if !metadata.is_file() {
            bail!("{} is not a regular file", path.display());
        }
    }
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .with_context(|| format!("tightening permissions on {}", path.display()))?;
    }
    file.write_all(bytes)
        .with_context(|| format!("appending {}", path.display()))?;
    file.flush()
        .with_context(|| format!("flushing {}", path.display()))?;
    Ok(())
}

/// Remove a user-private file. Missing files are accepted.
pub fn remove_private_file(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.is_dir() {
                bail!("{} is a directory", path.display());
            }
            fs::remove_file(path).with_context(|| format!("removing {}", path.display()))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| format!("reading metadata {}", path.display())),
    }
}

fn create_private_dir(dir: &Path) -> Result<()> {
    if dir.exists() {
        return Ok(());
    }
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(dir)
        .with_context(|| format!("creating private directory {}", dir.display()))
}

fn temp_path(path: &Path) -> PathBuf {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("rusmux");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    for attempt in 0..32u32 {
        let candidate = parent.join(format!(
            ".{name}.{}.{}.{}.tmp",
            std::process::id(),
            nanos,
            attempt
        ));
        if !candidate.exists() {
            return candidate;
        }
    }
    parent.join(format!(".{name}.{}.tmp", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_directory(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("rusmux-storage-{name}-{}", std::process::id()))
    }

    #[test]
    fn atomic_write_round_trips_and_limits_reads() {
        let dir = test_directory("atomic");
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("config.toml");
        write_private_atomic(&path, "font_size = 15\n").unwrap();
        assert_eq!(
            read_limited_string(&path, 1024, "test file").unwrap(),
            "font_size = 15\n"
        );
        assert!(read_limited_string(&path, 4, "test file").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn new_private_files_and_directories_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let dir = test_directory("permissions");
        let _ = fs::remove_dir_all(&dir);
        let nested = dir.join("nested");
        let path = nested.join("history.log");
        append_private(&path, b"entry\n").unwrap();
        let file_mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        let dir_mode = fs::metadata(&nested).unwrap().permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o600);
        assert_eq!(dir_mode, 0o700);

        write_private_atomic(&nested.join("config.toml"), "a = 1\n").unwrap();
        let config_mode = fs::metadata(nested.join("config.toml"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(config_mode, 0o600);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn symbolic_links_are_refused_for_reads_and_appends() {
        use std::os::unix::fs::symlink;

        let dir = test_directory("symlink");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("target.txt");
        fs::write(&target, "original").unwrap();
        let link = dir.join("config.toml");
        symlink(&target, &link).unwrap();

        assert!(read_limited_string(&link, 1024, "test file").is_err());
        assert!(append_private(&link, b"changed").is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "original");
        let _ = fs::remove_dir_all(&dir);
    }
}
