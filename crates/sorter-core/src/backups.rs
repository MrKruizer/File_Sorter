//! Retention cleanup for displaced overwrite backups (T-028).

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use crate::error::CoreError;
use crate::journal::{Journal, OperationStatus};
use crate::paths::DataPaths;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BackupCleanupReport {
    /// Top-level entries under `backups/` that were removed.
    pub removed_entries: usize,
    /// Files removed inside those entries.
    pub removed_files: usize,
    pub bytes_freed: u64,
    /// Entries that could not be inspected or removed.
    pub errors: usize,
}

fn tree_stats(path: &Path) -> (u64, usize) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return (0, 0);
    };
    if meta.file_type().is_symlink() {
        return (0, 0);
    }
    if meta.is_dir() {
        let mut bytes = 0u64;
        let mut files = 0usize;
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                let (child_bytes, child_files) = tree_stats(&entry.path());
                bytes += child_bytes;
                files += child_files;
            }
        }
        (bytes, files)
    } else {
        (meta.len(), 1)
    }
}

fn is_older_than(modified: SystemTime, now: SystemTime, retention: Duration) -> bool {
    match now.duration_since(modified) {
        Ok(age) => age > retention,
        // A timestamp in the future is treated as fresh.
        Err(_) => false,
    }
}

/// Removes backup entries under `<data>/backups/` older than `keep_days`.
///
/// Only direct children of the backups directory are considered. Symlinks are
/// skipped, and backup directories belonging to journal operations that are
/// still `Running` are never touched. Failures on individual entries are
/// counted in [`BackupCleanupReport::errors`] without aborting the cleanup.
pub fn cleanup_old_backups(
    paths: &DataPaths,
    keep_days: u32,
) -> Result<BackupCleanupReport, CoreError> {
    if !(1..=3650).contains(&keep_days) {
        return Err(CoreError::InvalidInput(
            "keep_backups_days must be in 1..=3650".to_owned(),
        ));
    }
    let dir = paths.backups_dir();
    let Ok(dir_meta) = fs::symlink_metadata(&dir) else {
        return Ok(BackupCleanupReport::default());
    };
    if dir_meta.file_type().is_symlink() {
        return Ok(BackupCleanupReport {
            errors: 1,
            ..BackupCleanupReport::default()
        });
    }
    if !dir_meta.is_dir() {
        return Ok(BackupCleanupReport::default());
    }

    // Read the journal before deleting anything: if it cannot be read we
    // cannot know which backups belong to running operations, so do nothing.
    let operations = Journal::new(paths).list_operations()?;
    let protected: HashSet<String> = operations
        .into_iter()
        .filter(|op| op.status == OperationStatus::Running)
        .map(|op| op.id)
        .collect();

    let now = SystemTime::now();
    let retention = Duration::from_secs(u64::from(keep_days) * 24 * 60 * 60);
    let mut report = BackupCleanupReport::default();
    let entries = fs::read_dir(&dir)?;
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => {
                report.errors += 1;
                continue;
            }
        };
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(_) => {
                report.errors += 1;
                continue;
            }
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if protected.contains(&name) {
            continue;
        }
        let modified = match meta.modified() {
            Ok(modified) => modified,
            Err(_) => {
                report.errors += 1;
                continue;
            }
        };
        if !is_older_than(modified, now, retention) {
            continue;
        }
        let (bytes, files) = tree_stats(&path);
        let result = if meta.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        match result {
            Ok(()) => {
                report.removed_entries += 1;
                report.removed_files += if meta.is_dir() { files } else { 1 };
                report.bytes_freed += bytes;
            }
            Err(_) => report.errors += 1,
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    #![allow(deprecated)]

    use super::*;
    use crate::config::ConflictPolicy;
    use crate::journal::OperationRecord;
    use std::path::PathBuf;
    use std::time::Duration;

    fn set_age(path: &Path, days_ago: u64) {
        let time = SystemTime::now() - Duration::from_secs(days_ago * 24 * 60 * 60);
        let file_time = filetime::FileTime::from_system_time(time);
        filetime::set_file_mtime(path, file_time).expect("set mtime");
    }

    #[test]
    fn cleanup_removes_only_expired_backups_inside_backups_dir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = DataPaths::at(dir.path().join("data"));
        paths.ensure_dirs().expect("ensure dirs");

        let old_op = paths.backups_dir().join("20260101-000000-aaaa");
        fs::create_dir_all(&old_op).expect("mkdir old op");
        fs::write(old_op.join("1-a.txt"), b"old backup").expect("write old backup");
        set_age(&old_op.join("1-a.txt"), 10);
        set_age(&old_op, 10);

        let new_op = paths.backups_dir().join("20261220-000000-bbbb");
        fs::create_dir_all(&new_op).expect("mkdir new op");
        fs::write(new_op.join("1-b.txt"), b"fresh").expect("write fresh");

        let loose_old = paths.backups_dir().join("loose-old.bin");
        fs::write(&loose_old, b"loose").expect("write loose");
        set_age(&loose_old, 10);

        let outside = paths.root.join("outside.txt");
        fs::write(&outside, b"keep me").expect("write outside");
        set_age(&outside, 10);

        let report = cleanup_old_backups(&paths, 5).expect("cleanup");
        assert_eq!(report.errors, 0);
        assert_eq!(report.removed_entries, 2);
        assert_eq!(report.removed_files, 2);
        assert_eq!(report.bytes_freed, 10 + 5);
        assert!(!old_op.exists());
        assert!(!loose_old.exists());
        assert!(new_op.join("1-b.txt").exists());
        assert!(
            outside.exists(),
            "files outside backups/ must stay untouched"
        );
    }

    #[test]
    fn cleanup_keeps_backup_of_running_operation() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = DataPaths::at(dir.path().join("data"));
        paths.ensure_dirs().expect("ensure dirs");
        let journal = Journal::new(&paths);
        let mut op = OperationRecord::new(
            journal.new_operation_id(),
            crate::journal::OperationKind::Sort,
            None,
            PathBuf::from("D:/Downloads"),
            ConflictPolicy::Overwrite,
            Vec::new(),
        );
        op.status = OperationStatus::Running;
        journal.save_operation(&op).expect("save running op");
        let backup_dir = paths.backups_dir().join(&op.id);
        fs::create_dir_all(&backup_dir).expect("mkdir backup");
        fs::write(backup_dir.join("1-a.txt"), b"payload").expect("write");
        set_age(&backup_dir.join("1-a.txt"), 10);
        set_age(&backup_dir, 10);

        let report = cleanup_old_backups(&paths, 1).expect("cleanup");
        assert_eq!(report.removed_entries, 0);
        assert!(backup_dir.exists(), "running operation backup is protected");
    }

    #[test]
    fn cleanup_rejects_invalid_retention() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = DataPaths::at(dir.path().join("data"));
        let err = cleanup_old_backups(&paths, 0).expect_err("zero days must fail");
        assert!(matches!(err, CoreError::InvalidInput(_)));
        assert_eq!(
            cleanup_old_backups(&paths, 30).expect("missing backups dir"),
            BackupCleanupReport::default()
        );
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_skips_symlinks() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        let paths = DataPaths::at(dir.path().join("data"));
        paths.ensure_dirs().expect("ensure dirs");
        let target = paths.root.join("real");
        fs::create_dir_all(&target).expect("mkdir target");
        fs::write(target.join("file.txt"), b"data").expect("write");
        set_age(&target, 10);
        let link = paths.backups_dir().join("link-op");
        symlink(&target, &link).expect("symlink");
        set_age(&target, 10);

        let report = cleanup_old_backups(&paths, 1).expect("cleanup");
        assert_eq!(report.removed_entries, 0);
        assert!(link.symlink_metadata().is_ok());
        assert!(target.join("file.txt").exists());
    }
}
