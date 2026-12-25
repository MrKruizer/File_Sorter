use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::CoreError;

/// Returns the backup file path next to `path` (`config.json` -> `config.json.bak`).
pub fn backup_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_owned());
    path.with_file_name(format!("{name}.bak"))
}

/// Atomically replaces `path` with `bytes`.
///
/// The data is written to a temporary file in the same directory and fsynced
/// before replacing the destination. When `make_backup` is true and the
/// destination exists, its previous contents are copied to `<path>.bak` first.
/// On Windows the destination is removed just before the rename; if the rename
/// fails, the backup is restored when possible.
pub fn atomic_write(path: &Path, bytes: &[u8], make_backup: bool) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let file_name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?;
    let tmp = parent.join(format!(
        ".{}.tmp-{}",
        file_name.to_string_lossy(),
        Uuid::new_v4()
    ));

    let write_result = (|| -> io::Result<()> {
        let mut file = File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }

    let backup = backup_path(path);
    let had_backup = if make_backup && path.exists() {
        if let Err(err) = fs::copy(path, &backup) {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        true
    } else {
        false
    };

    #[cfg(windows)]
    let replace_result = (|| -> io::Result<()> {
        if path.exists() {
            fs::remove_file(path)?;
        }
        fs::rename(&tmp, path)
    })();
    #[cfg(not(windows))]
    let replace_result = fs::rename(&tmp, path);

    if let Err(err) = replace_result {
        let _ = fs::remove_file(&tmp);
        if had_backup && !path.exists() {
            let _ = fs::copy(&backup, path);
        }
        return Err(err);
    }

    #[cfg(unix)]
    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }

    Ok(())
}

/// Result of a single verified move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveOutcome {
    pub size: u64,
    /// SHA-256 of the moved file. Computed before the move for both
    /// same-volume renames and cross-volume copies (0 for directories).
    pub sha256: Option<String>,
}

/// Returns the modification time as nanoseconds since the Unix epoch.
pub fn file_mtime_ns(meta: &fs::Metadata) -> Option<u64> {
    meta.modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_nanos() as u64)
}

/// Computes SHA-256 of a file, checking `cancel` between 1 MiB chunks.
pub fn sha256_file(path: &Path, cancel: &AtomicBool) -> Result<String, CoreError> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(CoreError::Cancelled);
        }
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn copy_file_verified(
    source: &Path,
    tmp: &Path,
    cancel: &AtomicBool,
) -> Result<(u64, String), CoreError> {
    let result = (|| -> Result<(u64, String), CoreError> {
        let source_hash = sha256_file(source, cancel)?;
        let mut input = File::open(source)?;
        let mut output = File::create(tmp)?;
        let mut hasher = Sha256::new();
        let mut buffer = vec![0u8; 1024 * 1024];
        let mut total = 0u64;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(CoreError::Cancelled);
            }
            let read = input.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            output.write_all(&buffer[..read])?;
            hasher.update(&buffer[..read]);
            total += read as u64;
        }
        output.sync_all()?;
        let copy_hash = format!("{:x}", hasher.finalize());
        if copy_hash != source_hash {
            return Err(CoreError::Integrity(format!(
                "hash mismatch while copying {}",
                source.display()
            )));
        }
        let source_size = fs::metadata(source)?.len();
        if source_size != total {
            return Err(CoreError::Integrity(format!(
                "size mismatch while copying {}",
                source.display()
            )));
        }
        Ok((total, copy_hash))
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

fn copy_dir_verified(source: &Path, tmp_dir: &Path, cancel: &AtomicBool) -> Result<(), CoreError> {
    fs::create_dir_all(tmp_dir)?;
    let mut stack = vec![(source.to_path_buf(), tmp_dir.to_path_buf())];
    while let Some((src_dir, dst_dir)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return Err(CoreError::Cancelled);
        }
        for entry in fs::read_dir(&src_dir)? {
            let entry = entry?;
            let file_type = entry.file_type()?;
            let name = entry.file_name();
            let src_path = entry.path();
            let dst_path = dst_dir.join(&name);
            if file_type.is_symlink() {
                return Err(CoreError::Unsupported(format!(
                    "symlink in tree: {}",
                    src_path.display()
                )));
            }
            if file_type.is_dir() {
                fs::create_dir_all(&dst_path)?;
                stack.push((src_path, dst_path));
            } else if file_type.is_file() {
                copy_file_verified(&src_path, &dst_path, cancel)?;
            } else {
                return Err(CoreError::Unsupported(format!(
                    "unsupported file type: {}",
                    src_path.display()
                )));
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn same_device(source: &Path, target_parent: &Path) -> Result<bool, CoreError> {
    use std::os::unix::fs::MetadataExt;
    let source_meta = fs::metadata(source)?;
    let target_meta = fs::metadata(target_parent)?;
    Ok(source_meta.dev() == target_meta.dev())
}

#[cfg(windows)]
fn same_device(source: &Path, target_parent: &Path) -> Result<bool, CoreError> {
    fn volume_prefix(path: &Path) -> Option<String> {
        let absolute = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir().ok()?.join(path)
        };
        let normalized = dunce::canonicalize(&absolute).unwrap_or(absolute);
        normalized
            .components()
            .next()
            .map(|component| component.as_os_str().to_string_lossy().to_lowercase())
    }
    Ok(volume_prefix(source) == volume_prefix(target_parent))
}

#[cfg(not(any(unix, windows)))]
fn same_device(_source: &Path, _target_parent: &Path) -> Result<bool, CoreError> {
    Ok(true)
}

/// Moves a file or directory from `source` to `target`.
///
/// Same-volume moves use an atomic rename. Cross-volume moves copy into a
/// temporary entry next to the target, verify SHA-256 and size for files (and
/// every file for directories), rename into place and only then remove the
/// source. `target` must not exist.
pub fn move_single(
    source: &Path,
    target: &Path,
    cancel: &AtomicBool,
) -> Result<MoveOutcome, CoreError> {
    if fs::symlink_metadata(target).is_ok() {
        return Err(CoreError::Conflict(format!(
            "target already exists: {}",
            target.display()
        )));
    }
    let source_meta = fs::symlink_metadata(source)?;
    if source_meta.file_type().is_symlink() {
        return Err(CoreError::Unsupported(format!(
            "symlink cannot be moved: {}",
            source.display()
        )));
    }
    let parent = target.parent().ok_or_else(|| {
        CoreError::InvalidInput(format!("target has no parent: {}", target.display()))
    })?;
    fs::create_dir_all(parent)?;

    if same_device(source, parent)? {
        if source_meta.is_dir() {
            fs::rename(source, target)?;
            return Ok(MoveOutcome {
                size: 0,
                sha256: None,
            });
        }
        // Hash before the atomic rename: cancellation or a read error must
        // leave the source untouched, and the journal gets a verifiable hash
        // for same-volume moves as well.
        let hash = sha256_file(source, cancel)?;
        fs::rename(source, target)?;
        let size = fs::symlink_metadata(target)
            .map(|meta| meta.len())
            .unwrap_or(source_meta.len());
        return Ok(MoveOutcome {
            size,
            sha256: Some(hash),
        });
    }

    if source_meta.is_dir() {
        let tmp = parent.join(format!(".sorter-{}.tmp", Uuid::new_v4()));
        if let Err(err) = copy_dir_verified(source, &tmp, cancel) {
            let _ = fs::remove_dir_all(&tmp);
            return Err(err);
        }
        if cancel.load(Ordering::Relaxed) {
            let _ = fs::remove_dir_all(&tmp);
            return Err(CoreError::Cancelled);
        }
        if let Err(err) = fs::rename(&tmp, target) {
            let _ = fs::remove_dir_all(&tmp);
            return Err(err.into());
        }
        fs::remove_dir_all(source)?;
        return Ok(MoveOutcome {
            size: 0,
            sha256: None,
        });
    }

    let tmp = parent.join(format!(".sorter-{}.tmp", Uuid::new_v4()));
    let (size, hash) = match copy_file_verified(source, &tmp, cancel) {
        Ok(value) => value,
        Err(err) => {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
    };
    if let Err(err) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    fs::remove_file(source)?;
    Ok(MoveOutcome {
        size,
        sha256: Some(hash),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_path_appends_bak() {
        assert_eq!(
            backup_path(Path::new("C:/data/config.json")),
            PathBuf::from("C:/data/config.json.bak")
        );
    }

    #[test]
    fn atomic_write_creates_and_backs_up() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("config.json");

        atomic_write(&file, b"first", true).expect("first write");
        assert_eq!(fs::read(&file).expect("read"), b"first");
        assert!(
            !backup_path(&file).exists(),
            "no backup before second write"
        );

        atomic_write(&file, b"second", true).expect("second write");
        assert_eq!(fs::read(&file).expect("read"), b"second");
        assert_eq!(
            fs::read(backup_path(&file)).expect("backup"),
            b"first",
            "backup must keep previous contents"
        );

        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .expect("read dir")
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".tmp-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temporary files left behind: {leftovers:?}"
        );
    }

    #[test]
    fn atomic_write_without_backup_keeps_old_backup() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("data.bin");
        atomic_write(&file, b"one", true).expect("write 1");
        atomic_write(&file, b"two", true).expect("write 2");
        atomic_write(&file, b"three", false).expect("write 3");
        assert_eq!(fs::read(&file).expect("read"), b"three");
        assert_eq!(
            fs::read(backup_path(&file)).expect("backup"),
            b"one",
            "backup is not updated when make_backup=false"
        );
    }

    #[test]
    fn sha256_file_hashes_content_and_honours_cancel() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("hello.txt");
        fs::write(&file, b"hello").expect("write");
        let cancel = AtomicBool::new(false);
        assert_eq!(
            sha256_file(&file, &cancel).expect("hash"),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
        cancel.store(true, Ordering::Relaxed);
        assert!(matches!(
            sha256_file(&file, &cancel),
            Err(CoreError::Cancelled)
        ));
    }

    #[test]
    fn copy_file_and_directory_are_verified() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cancel = AtomicBool::new(false);

        let source = dir.path().join("source.txt");
        fs::write(&source, b"payload").expect("write");
        let tmp_file = dir.path().join("copy.tmp");
        let (size, hash) = copy_file_verified(&source, &tmp_file, &cancel).expect("copy file");
        assert_eq!(size, 7);
        assert_eq!(hash, sha256_file(&source, &cancel).expect("hash"));
        assert_eq!(fs::read(&tmp_file).expect("read copy"), b"payload");

        let source_dir = dir.path().join("tree");
        fs::create_dir_all(source_dir.join("nested")).expect("mkdir");
        fs::write(source_dir.join("a.txt"), b"a").expect("write a");
        fs::write(source_dir.join("nested").join("b.txt"), b"b").expect("write b");
        fs::create_dir_all(source_dir.join("empty")).expect("mkdir empty");
        let tmp_dir = dir.path().join("tree-copy");
        copy_dir_verified(&source_dir, &tmp_dir, &cancel).expect("copy dir");
        assert_eq!(fs::read(tmp_dir.join("a.txt")).expect("a"), b"a");
        assert_eq!(
            fs::read(tmp_dir.join("nested").join("b.txt")).expect("b"),
            b"b"
        );
        assert!(tmp_dir.join("empty").is_dir());
    }

    #[test]
    fn move_single_moves_file_and_directory_same_volume() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cancel = AtomicBool::new(false);

        let source = dir.path().join("a.txt");
        fs::write(&source, b"content").expect("write");
        let target = dir.path().join("nested").join("b.txt");
        let outcome = move_single(&source, &target, &cancel).expect("move file");
        assert_eq!(outcome.size, 7);
        assert_eq!(
            outcome.sha256.as_deref(),
            Some(sha256_file(&target, &cancel).expect("hash").as_str()),
            "same-volume moves must store SHA-256"
        );
        assert!(!source.exists());
        assert_eq!(fs::read(&target).expect("read target"), b"content");

        let conflict = move_single(&target, &target, &cancel);
        assert!(matches!(conflict, Err(CoreError::Conflict(_))));

        // Cancellation while hashing a same-volume file must leave it in place.
        let cancelled_source = dir.path().join("cancelled.txt");
        fs::write(&cancelled_source, b"keep").expect("write");
        let cancelled_target = dir.path().join("nested").join("cancelled.txt");
        let cancelled = AtomicBool::new(true);
        let outcome = move_single(&cancelled_source, &cancelled_target, &cancelled);
        assert!(matches!(outcome, Err(CoreError::Cancelled)));
        assert!(cancelled_source.exists());
        assert!(!cancelled_target.exists());

        let source_dir = dir.path().join("folder");
        fs::create_dir_all(source_dir.join("inner")).expect("mkdir");
        fs::write(source_dir.join("inner").join("x.txt"), b"x").expect("write");
        let target_dir = dir.path().join("moved").join("folder");
        move_single(&source_dir, &target_dir, &cancel).expect("move dir");
        assert!(!source_dir.exists());
        assert_eq!(
            fs::read(target_dir.join("inner").join("x.txt")).expect("read"),
            b"x"
        );
    }
}
