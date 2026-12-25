use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::config::ConflictPolicy;
use crate::error::CoreError;
use crate::execute::ExecProgress;
use crate::fsutil::{file_mtime_ns, move_single, sha256_file};
use crate::journal::{
    timestamp_now, ItemState, Journal, JournalItem, OperationKind, OperationRecord, OperationStatus,
};
use crate::path_guard::is_program_files;
use crate::paths::DataPaths;
use crate::plan::available_renamed_path;
use crate::scan::EntryKind;

enum UndoCheck {
    Cancelled,
    Skip(&'static str),
}

struct UndoIntegrity<'a> {
    is_dir: bool,
    size: u64,
    mtime_ns: Option<u64>,
    sha256: Option<&'a str>,
}

fn path_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Verifies the moved target and returns the destination for the restore.
///
/// When `allow_rename` is true and the original source is occupied, a free
/// `source (n).ext` path is chosen instead of skipping (`source_exists`).
/// The existing source is never overwritten.
fn check_undo_target(
    target: &Path,
    source: &Path,
    integrity: UndoIntegrity<'_>,
    cancel: &AtomicBool,
    allow_rename: bool,
) -> Result<PathBuf, UndoCheck> {
    let Ok(meta) = fs::symlink_metadata(target) else {
        return Err(UndoCheck::Skip("target_missing"));
    };
    if meta.is_dir() != integrity.is_dir {
        return Err(UndoCheck::Skip("type_changed"));
    }
    if !integrity.is_dir && meta.len() != integrity.size {
        return Err(UndoCheck::Skip("modified_after_move"));
    }
    if let Some(expected) = integrity.mtime_ns {
        if file_mtime_ns(&meta) != Some(expected) {
            return Err(UndoCheck::Skip("modified_after_move"));
        }
    }
    if let Some(expected) = integrity.sha256 {
        match sha256_file(target, cancel) {
            Ok(hash) if hash == expected => {}
            Ok(_) => return Err(UndoCheck::Skip("modified_after_move")),
            Err(CoreError::Cancelled) => return Err(UndoCheck::Cancelled),
            Err(_) => return Err(UndoCheck::Skip("unreadable")),
        }
    }
    if !path_exists(source) {
        return Ok(source.to_path_buf());
    }
    if allow_rename {
        available_renamed_path(source, integrity.is_dir).ok_or(UndoCheck::Skip("rename_exhausted"))
    } else {
        Err(UndoCheck::Skip("source_exists"))
    }
}

fn undo_template(item: &JournalItem) -> JournalItem {
    let primary_needs_undo = item.state == ItemState::Moved;
    let any_attachment_needs_undo = item
        .attachments
        .iter()
        .any(|attachment| attachment.state == ItemState::Moved);
    let mut clone = item.clone();
    clone.state = if primary_needs_undo || any_attachment_needs_undo {
        ItemState::Planned
    } else {
        ItemState::Skipped
    };
    clone.error = None;
    for attachment in &mut clone.attachments {
        attachment.error = None;
        attachment.state = if attachment.state == ItemState::Moved {
            ItemState::Planned
        } else {
            ItemState::Skipped
        };
    }
    clone
}

/// Sort operations inside Program Files / Program Files (x86) that still have
/// moved items which can be restored by undo.
///
/// Older Sorter versions could be configured to sort Program Files; moved
/// files may be referenced by `PATH` or installed applications. The UI warns
/// about these operations and lets the user undo them (undo only restores
/// files, so it is allowed even though Program Files is blocked for sorting).
pub fn program_files_operations(operations: &[OperationRecord]) -> Vec<&OperationRecord> {
    operations
        .iter()
        .filter(|op| {
            op.kind == OperationKind::Sort
                && is_program_files(&op.parent)
                && undo_block_reason(op).is_none()
        })
        .collect()
}

fn eligible_for_undo(item: &JournalItem) -> bool {
    item.state == ItemState::Moved
        || (item.state == ItemState::Undone
            && item
                .attachments
                .iter()
                .any(|attachment| attachment.state == ItemState::Moved))
}

/// Reason why an operation cannot be undone (used by the UI before offering undo).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UndoBlockReason {
    NotSortOperation,
    StillRunning,
    NothingToUndo,
}

/// Returns why `op` cannot be undone, or `None` when an undo can be attempted.
///
/// Individual items may still be skipped during undo (modified files, occupied
/// sources, missing backups); this only checks operation-level eligibility.
pub fn undo_block_reason(op: &OperationRecord) -> Option<UndoBlockReason> {
    if op.kind != OperationKind::Sort {
        return Some(UndoBlockReason::NotSortOperation);
    }
    if op.status == OperationStatus::Running {
        return Some(UndoBlockReason::StillRunning);
    }
    if !op.items.iter().any(eligible_for_undo) {
        return Some(UndoBlockReason::NothingToUndo);
    }
    None
}

fn mark_remaining_cancelled(undo_op: &mut OperationRecord, from_idx: usize) {
    for (idx, item) in undo_op.items.iter_mut().enumerate().skip(from_idx) {
        if item.state == ItemState::Planned {
            item.state = ItemState::Cancelled;
        }
        let mut cancelled_attachment = false;
        for attachment in &mut item.attachments {
            if attachment.state == ItemState::Planned {
                attachment.state = ItemState::Cancelled;
                cancelled_attachment = true;
            }
        }
        if idx == from_idx && item.state == ItemState::Moved && cancelled_attachment {
            item.state = ItemState::Failed;
            item.error = Some("cancelled".to_owned());
        }
    }
}

fn save_both(
    journal: &Journal,
    original: &OperationRecord,
    undo_op: &OperationRecord,
) -> Result<(), CoreError> {
    journal.save_operation(undo_op)?;
    journal.save_operation(original)?;
    Ok(())
}

/// Safely undoes a completed/partial/cancelled/interrupted sort operation.
///
/// Items are processed in reverse order. Every item is verified before moving:
/// the target must exist and size/mtime/SHA-256 must still match the journal.
/// If the original source is occupied, `ConflictPolicy::Rename` restores to a
/// free `source (n).ext` path; other policies skip with `source_exists`.
/// The existing source is never overwritten. Modified or conflicting items
/// are skipped with a reason; a partial undo is recorded.
pub fn undo_operation(
    op_id: &str,
    paths: &DataPaths,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(ExecProgress),
) -> Result<OperationRecord, CoreError> {
    let journal = Journal::new(paths);
    let mut original = journal.load_operation(op_id)?;
    if let Some(reason) = undo_block_reason(&original) {
        let message = match reason {
            UndoBlockReason::NotSortOperation => "only sort operations can be undone",
            UndoBlockReason::StillRunning => "operation is still running; recover it first",
            UndoBlockReason::NothingToUndo => "operation has nothing to undo",
        };
        return Err(CoreError::InvalidInput(message.to_owned()));
    }

    let undo_items: Vec<JournalItem> = original.items.iter().map(undo_template).collect();
    let mut undo_op = OperationRecord::new(
        journal.new_operation_id(),
        OperationKind::Undo,
        Some(op_id.to_owned()),
        original.parent.clone(),
        original.policy,
        undo_items,
    );
    journal.save_operation(&undo_op)?;

    let indices: Vec<usize> = (0..original.items.len())
        .filter(|&idx| eligible_for_undo(&original.items[idx]))
        .rev()
        .collect();
    let total = indices.len();
    let mut processed = 0usize;
    let mut cancelled = false;
    let mut undone_any = false;
    let allow_rename = original.policy == ConflictPolicy::Rename;

    for idx in indices {
        if cancelled {
            break;
        }
        let current_name = original.items[idx]
            .source
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        progress(ExecProgress {
            done: processed,
            total,
            current: current_name,
        });
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            mark_remaining_cancelled(&mut undo_op, idx);
            journal.save_operation(&undo_op)?;
            break;
        }

        let source = original.items[idx].source.clone();
        let target = original.items[idx].target.clone();
        let is_dir = original.items[idx].kind == EntryKind::Dir;

        if original.items[idx].state == ItemState::Moved {
            undo_op.items[idx].state = ItemState::Moving;
            journal.save_operation(&undo_op)?;
            let destination = match check_undo_target(
                &target,
                &source,
                UndoIntegrity {
                    is_dir,
                    size: original.items[idx].size,
                    mtime_ns: original.items[idx].mtime_ns,
                    sha256: original.items[idx].sha256.as_deref(),
                },
                cancel,
                allow_rename,
            ) {
                Ok(destination) => destination,
                Err(UndoCheck::Cancelled) => {
                    undo_op.items[idx].state = ItemState::Cancelled;
                    cancelled = true;
                    mark_remaining_cancelled(&mut undo_op, idx);
                    journal.save_operation(&undo_op)?;
                    break;
                }
                Err(UndoCheck::Skip(code)) => {
                    undo_op.items[idx].state = ItemState::Failed;
                    undo_op.items[idx].error = Some(code.to_owned());
                    journal.save_operation(&undo_op)?;
                    processed += 1;
                    continue;
                }
            };
            match move_single(&target, &destination, cancel) {
                Ok(_) => {
                    undo_op.items[idx].source = destination.clone();
                    let backup = original.items[idx].backup.clone();
                    let mut backup_error: Option<String> = None;
                    if let Some(backup) = backup {
                        if !path_exists(&backup.path) {
                            backup_error = Some("backup_missing".to_owned());
                        } else if let Err(err) =
                            move_single(&backup.path, &target, &AtomicBool::new(false))
                        {
                            backup_error = Some(format!("backup_restore_failed: {err}"));
                        } else {
                            original.items[idx].backup = None;
                        }
                    }
                    original.items[idx].state = ItemState::Undone;
                    original.items[idx].error = backup_error.clone();
                    undone_any = true;
                    if let Some(err) = backup_error {
                        undo_op.items[idx].state = ItemState::Failed;
                        undo_op.items[idx].error = Some(err);
                        save_both(&journal, &original, &undo_op)?;
                        processed += 1;
                        continue;
                    }
                    undo_op.items[idx].state = ItemState::Moved;
                    save_both(&journal, &original, &undo_op)?;
                }
                Err(CoreError::Cancelled) => {
                    undo_op.items[idx].state = ItemState::Cancelled;
                    cancelled = true;
                    mark_remaining_cancelled(&mut undo_op, idx);
                    journal.save_operation(&undo_op)?;
                    break;
                }
                Err(err) => {
                    undo_op.items[idx].state = ItemState::Failed;
                    undo_op.items[idx].error = Some(err.to_string());
                    journal.save_operation(&undo_op)?;
                    processed += 1;
                    continue;
                }
            }
        }

        let attachment_count = original.items[idx].attachments.len();
        let mut attachment_failed = false;
        for attachment_idx in (0..attachment_count).rev() {
            if original.items[idx].attachments[attachment_idx].state != ItemState::Moved {
                continue;
            }
            if cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break;
            }
            undo_op.items[idx].attachments[attachment_idx].state = ItemState::Moving;
            journal.save_operation(&undo_op)?;
            let att_source = original.items[idx].attachments[attachment_idx]
                .source
                .clone();
            let att_target = original.items[idx].attachments[attachment_idx]
                .target
                .clone();
            let att_destination = match check_undo_target(
                &att_target,
                &att_source,
                UndoIntegrity {
                    is_dir: false,
                    size: original.items[idx].attachments[attachment_idx].size,
                    mtime_ns: original.items[idx].attachments[attachment_idx].mtime_ns,
                    sha256: original.items[idx].attachments[attachment_idx]
                        .sha256
                        .as_deref(),
                },
                cancel,
                allow_rename,
            ) {
                Ok(destination) => destination,
                Err(UndoCheck::Cancelled) => {
                    undo_op.items[idx].attachments[attachment_idx].state = ItemState::Cancelled;
                    cancelled = true;
                    break;
                }
                Err(UndoCheck::Skip(code)) => {
                    undo_op.items[idx].attachments[attachment_idx].state = ItemState::Failed;
                    undo_op.items[idx].attachments[attachment_idx].error = Some(code.to_owned());
                    original.items[idx].attachments[attachment_idx].error = Some(code.to_owned());
                    attachment_failed = true;
                    journal.save_operation(&undo_op)?;
                    continue;
                }
            };
            match move_single(&att_target, &att_destination, cancel) {
                Ok(_) => {
                    undo_op.items[idx].attachments[attachment_idx].source = att_destination.clone();
                    let backup = original.items[idx].attachments[attachment_idx]
                        .backup
                        .clone();
                    let mut backup_error: Option<String> = None;
                    if let Some(backup) = backup {
                        if !path_exists(&backup.path) {
                            backup_error = Some("backup_missing".to_owned());
                        } else if let Err(err) =
                            move_single(&backup.path, &att_target, &AtomicBool::new(false))
                        {
                            backup_error = Some(format!("backup_restore_failed: {err}"));
                        } else {
                            original.items[idx].attachments[attachment_idx].backup = None;
                        }
                    }
                    original.items[idx].attachments[attachment_idx].state = ItemState::Undone;
                    original.items[idx].attachments[attachment_idx].error = backup_error.clone();
                    undone_any = true;
                    if let Some(err) = backup_error {
                        undo_op.items[idx].attachments[attachment_idx].state = ItemState::Failed;
                        undo_op.items[idx].attachments[attachment_idx].error = Some(err);
                        attachment_failed = true;
                    } else {
                        undo_op.items[idx].attachments[attachment_idx].state = ItemState::Moved;
                    }
                    save_both(&journal, &original, &undo_op)?;
                }
                Err(CoreError::Cancelled) => {
                    undo_op.items[idx].attachments[attachment_idx].state = ItemState::Cancelled;
                    cancelled = true;
                    break;
                }
                Err(err) => {
                    undo_op.items[idx].attachments[attachment_idx].state = ItemState::Failed;
                    undo_op.items[idx].attachments[attachment_idx].error = Some(err.to_string());
                    original.items[idx].attachments[attachment_idx].error = Some(err.to_string());
                    attachment_failed = true;
                    journal.save_operation(&undo_op)?;
                }
            }
        }

        if cancelled {
            mark_remaining_cancelled(&mut undo_op, idx);
            journal.save_operation(&undo_op)?;
            break;
        }

        let all_attachments_undone = original.items[idx]
            .attachments
            .iter()
            .all(|attachment| attachment.state != ItemState::Moved);
        if attachment_failed || !all_attachments_undone {
            undo_op.items[idx].state = ItemState::Failed;
            if undo_op.items[idx].error.is_none() {
                undo_op.items[idx].error = Some("attachment_undo_failed".to_owned());
            }
        } else if original.items[idx].state == ItemState::Undone {
            undo_op.items[idx].state = ItemState::Moved;
        }
        save_both(&journal, &original, &undo_op)?;
        processed += 1;
    }

    let remaining_moved = original.items.iter().any(|item| {
        item.state == ItemState::Moved
            || item
                .attachments
                .iter()
                .any(|attachment| attachment.state == ItemState::Moved)
    });
    let undo_failures = undo_op.items.iter().any(|item| {
        item.state == ItemState::Failed
            || item
                .attachments
                .iter()
                .any(|attachment| attachment.state == ItemState::Failed)
    });

    if undone_any || cancelled {
        original.status = if !remaining_moved {
            if undo_failures {
                OperationStatus::UndoPartial
            } else {
                OperationStatus::Undone
            }
        } else {
            OperationStatus::UndoPartial
        };
    }
    undo_op.status = if cancelled {
        OperationStatus::Cancelled
    } else if undo_failures {
        if undone_any {
            OperationStatus::Partial
        } else {
            OperationStatus::Failed
        }
    } else if remaining_moved {
        OperationStatus::Partial
    } else {
        OperationStatus::Completed
    };
    let finished = timestamp_now();
    original.finished_at = Some(finished.clone());
    undo_op.finished_at = Some(finished);
    save_both(&journal, &original, &undo_op)?;
    progress(ExecProgress {
        done: processed,
        total,
        current: None,
    });
    Ok(undo_op)
}

#[cfg(test)]
mod tests {
    #![allow(deprecated)]

    use super::*;
    use crate::config::{ConflictPolicy, FolderSettings};
    use crate::execute::execute_plan;
    use crate::journal::OperationStatus;
    use crate::path_guard::PathGuard;
    use crate::plan::build_plan;
    use std::fs::File;
    use std::io::Write;
    use std::sync::Arc;
    use std::time::{Duration, UNIX_EPOCH};

    fn safe_tempdir() -> tempfile::TempDir {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp");
        fs::create_dir_all(&base).expect("create test temp base");
        let base = dunce::canonicalize(&base).expect("canonical test temp base");
        tempfile::Builder::new()
            .prefix("sorter-undo-")
            .tempdir_in(&base)
            .expect("tempdir")
    }

    struct Fixture {
        _base: tempfile::TempDir,
        parent: std::path::PathBuf,
        paths: DataPaths,
        guard: PathGuard,
    }

    fn setup() -> Fixture {
        let base = safe_tempdir();
        let parent = base.path().join("parent");
        fs::create_dir_all(&parent).expect("mkdir parent");
        let paths = DataPaths::at(base.path().join("appdata"));
        let guard = PathGuard::new(paths.root.clone());
        Fixture {
            _base: base,
            parent,
            paths,
            guard,
        }
    }

    fn write_file(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir parent");
        }
        let mut file = File::create(path).expect("create file");
        file.write_all(bytes).expect("write file");
    }

    fn set_mtime(path: &Path, unix_seconds: u64) {
        let time = UNIX_EPOCH + Duration::from_secs(unix_seconds);
        filetime::set_file_mtime(path, filetime::FileTime::from_system_time(time))
            .expect("set mtime");
    }

    fn day_dir(parent: &Path, type_folder: &str) -> std::path::PathBuf {
        parent.join("2020").join("09").join("13").join(type_folder)
    }

    fn run_sort(fx: &Fixture, settings: &FolderSettings) -> OperationRecord {
        let plan = build_plan(&fx.parent, settings, &fx.guard).expect("plan");
        execute_plan(&plan, &fx.paths, &AtomicBool::new(false), &mut |_| {}).expect("execute")
    }

    #[test]
    fn undo_restores_files_and_attachments() {
        let fx = setup();
        let a = fx.parent.join("a.txt");
        write_file(&a, b"hello");
        set_mtime(&a, 1_600_000_000);
        let report = fx.parent.join("Report.docx");
        write_file(&report, b"doc");
        set_mtime(&report, 1_600_000_000);
        let temp = fx.parent.join("~$Report.docx");
        write_file(&temp, b"lock");
        let folder = fx.parent.join("sub");
        fs::create_dir(&folder).expect("mkdir");
        write_file(&folder.join("inner.txt"), b"inner");
        set_mtime(&folder, 1_600_000_000);

        let settings = FolderSettings::new(&fx.parent);
        let op = run_sort(&fx, &settings);
        assert_eq!(op.status, OperationStatus::Completed);
        let docs = day_dir(&fx.parent, "Текстовые документы");
        assert!(docs.join("a.txt").exists());
        assert!(!a.exists());

        let cancel = AtomicBool::new(false);
        let undo = undo_operation(&op.id, &fx.paths, &cancel, &mut |_| {}).expect("undo");
        assert_eq!(undo.kind, OperationKind::Undo);
        assert_eq!(undo.undo_of.as_deref(), Some(op.id.as_str()));
        assert_eq!(undo.status, OperationStatus::Completed);
        assert_eq!(fs::read(&a).expect("a"), b"hello");
        assert_eq!(fs::read(&report).expect("report"), b"doc");
        assert_eq!(fs::read(&temp).expect("temp"), b"lock");
        assert_eq!(fs::read(folder.join("inner.txt")).expect("inner"), b"inner");
        assert!(!docs.join("a.txt").exists());
        assert!(!docs.join("Report.docx").exists());
        assert!(!docs.join("~$Report.docx").exists());
        assert!(!fx.parent.join("2020/09/13/Папки/sub").exists());

        let journal = Journal::new(&fx.paths);
        let original = journal.load_operation(&op.id).expect("original");
        assert_eq!(original.status, OperationStatus::Undone);
        assert!(original.items.iter().all(|i| i.state == ItemState::Undone));
        assert!(original
            .items
            .iter()
            .flat_map(|i| &i.attachments)
            .all(|a| a.state == ItemState::Undone));
        let loaded_undo = journal.load_operation(&undo.id).expect("undo op");
        assert_eq!(loaded_undo.status, OperationStatus::Completed);
    }

    #[test]
    fn undo_overwrite_restores_displaced_target() {
        let fx = setup();
        let source = fx.parent.join("a.txt");
        write_file(&source, b"new");
        set_mtime(&source, 1_600_000_000);
        let docs = day_dir(&fx.parent, "Текстовые документы");
        write_file(&docs.join("a.txt"), b"old");
        let mut settings = FolderSettings::new(&fx.parent);
        settings.conflict_policy = ConflictPolicy::Overwrite;
        let op = run_sort(&fx, &settings);
        assert_eq!(fs::read(docs.join("a.txt")).expect("new"), b"new");
        let backup_path = op.items[0].backup.as_ref().expect("backup").path.clone();
        assert!(backup_path.exists());

        let undo =
            undo_operation(&op.id, &fx.paths, &AtomicBool::new(false), &mut |_| {}).expect("undo");
        assert_eq!(undo.status, OperationStatus::Completed);
        assert_eq!(fs::read(docs.join("a.txt")).expect("old"), b"old");
        assert_eq!(fs::read(&source).expect("new"), b"new");
        assert!(!backup_path.exists(), "backup moved back to target");
        let original = Journal::new(&fx.paths)
            .load_operation(&op.id)
            .expect("original");
        assert_eq!(original.status, OperationStatus::Undone);
        assert!(original.items[0].backup.is_none());
    }

    #[test]
    fn undo_skips_modified_file_and_leaves_original_unchanged() {
        let fx = setup();
        let source = fx.parent.join("a.txt");
        write_file(&source, b"hello");
        set_mtime(&source, 1_600_000_000);
        let settings = FolderSettings::new(&fx.parent);
        let op = run_sort(&fx, &settings);
        let target = day_dir(&fx.parent, "Текстовые документы").join("a.txt");
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(&target)
            .expect("open");
        file.write_all(b" changed").expect("append");
        drop(file);

        let undo =
            undo_operation(&op.id, &fx.paths, &AtomicBool::new(false), &mut |_| {}).expect("undo");
        assert_eq!(undo.status, OperationStatus::Failed);
        assert_eq!(undo.items[0].state, ItemState::Failed);
        assert_eq!(undo.items[0].error.as_deref(), Some("modified_after_move"));
        assert!(target.exists(), "modified target stays in place");
        assert!(!source.exists());
        let original = Journal::new(&fx.paths)
            .load_operation(&op.id)
            .expect("original");
        assert_eq!(original.status, OperationStatus::Completed);
        assert_eq!(original.items[0].state, ItemState::Moved);
    }

    #[test]
    fn undo_skips_when_source_is_occupied() {
        let fx = setup();
        let source = fx.parent.join("a.txt");
        write_file(&source, b"hello");
        set_mtime(&source, 1_600_000_000);
        let settings = FolderSettings::new(&fx.parent);
        let op = run_sort(&fx, &settings);
        write_file(&source, b"new file at source");

        let undo =
            undo_operation(&op.id, &fx.paths, &AtomicBool::new(false), &mut |_| {}).expect("undo");
        assert_eq!(undo.status, OperationStatus::Failed);
        assert_eq!(undo.items[0].error.as_deref(), Some("source_exists"));
        assert_eq!(fs::read(&source).expect("source"), b"new file at source");
        assert!(day_dir(&fx.parent, "Текстовые документы")
            .join("a.txt")
            .exists());
    }

    #[test]
    fn undo_renames_restored_file_when_source_is_occupied_and_policy_is_rename() {
        let fx = setup();
        let source = fx.parent.join("a.txt");
        write_file(&source, b"hello");
        set_mtime(&source, 1_600_000_000);
        let mut settings = FolderSettings::new(&fx.parent);
        settings.conflict_policy = ConflictPolicy::Rename;
        let op = run_sort(&fx, &settings);
        write_file(&source, b"new file at source");

        let undo =
            undo_operation(&op.id, &fx.paths, &AtomicBool::new(false), &mut |_| {}).expect("undo");
        assert_eq!(undo.status, OperationStatus::Completed);
        let renamed = fx.parent.join("a (1).txt");
        assert_eq!(fs::read(&renamed).expect("renamed restore"), b"hello");
        assert_eq!(
            fs::read(&source).expect("occupied source"),
            b"new file at source"
        );
        assert!(!day_dir(&fx.parent, "Текстовые документы")
            .join("a.txt")
            .exists());
        assert_eq!(undo.items[0].state, ItemState::Moved);
        assert_eq!(
            undo.items[0].source, renamed,
            "undo journal records the actual restored path"
        );
        let original = Journal::new(&fx.paths)
            .load_operation(&op.id)
            .expect("original");
        assert_eq!(original.status, OperationStatus::Undone);
        assert_eq!(original.items[0].state, ItemState::Undone);
        assert_eq!(original.items[0].source, source);
    }

    #[test]
    fn undo_verifies_sha256_for_same_volume_moves() {
        let fx = setup();
        let source = fx.parent.join("a.txt");
        write_file(&source, b"hello");
        set_mtime(&source, 1_600_000_000);
        let settings = FolderSettings::new(&fx.parent);
        let op = run_sort(&fx, &settings);
        assert!(
            op.items[0].sha256.is_some(),
            "same-volume move must store SHA-256 in the journal"
        );
        let target = day_dir(&fx.parent, "Текстовые документы").join("a.txt");
        let mtime =
            filetime::FileTime::from_last_modification_time(&fs::metadata(&target).expect("meta"));
        fs::write(&target, b"HELLO").expect("replace with same size");
        filetime::set_file_mtime(&target, mtime).expect("restore mtime");

        let undo =
            undo_operation(&op.id, &fx.paths, &AtomicBool::new(false), &mut |_| {}).expect("undo");
        assert_eq!(undo.status, OperationStatus::Failed);
        assert_eq!(undo.items[0].state, ItemState::Failed);
        assert_eq!(undo.items[0].error.as_deref(), Some("modified_after_move"));
        assert_eq!(fs::read(&target).expect("target"), b"HELLO");
        assert!(!source.exists());
    }

    #[test]
    fn undo_is_partial_when_one_item_was_modified() {
        let fx = setup();
        for name in ["a.txt", "b.txt"] {
            let path = fx.parent.join(name);
            write_file(&path, b"data");
            set_mtime(&path, 1_600_000_000);
        }
        let settings = FolderSettings::new(&fx.parent);
        let op = run_sort(&fx, &settings);
        let docs = day_dir(&fx.parent, "Текстовые документы");
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(docs.join("a.txt"))
            .expect("open");
        file.write_all(b"!").expect("append");
        drop(file);

        let undo =
            undo_operation(&op.id, &fx.paths, &AtomicBool::new(false), &mut |_| {}).expect("undo");
        assert_eq!(undo.status, OperationStatus::Partial);
        assert_eq!(fs::read(fx.parent.join("b.txt")).expect("b"), b"data");
        assert!(docs.join("a.txt").exists());
        assert!(!fx.parent.join("a.txt").exists());
        let original = Journal::new(&fx.paths)
            .load_operation(&op.id)
            .expect("original");
        assert_eq!(original.status, OperationStatus::UndoPartial);
    }

    #[test]
    fn interrupted_operation_is_recovered_and_undone() {
        let fx = setup();
        let source = fx.parent.join("a.txt");
        write_file(&source, b"hello");
        set_mtime(&source, 1_600_000_000);
        let settings = FolderSettings::new(&fx.parent);
        let op = run_sort(&fx, &settings);

        // Simulate a crash after the rename but before the "moved" journal write.
        let journal = Journal::new(&fx.paths);
        let mut broken = op.clone();
        broken.status = OperationStatus::Running;
        broken.finished_at = None;
        broken.items[0].state = ItemState::Moving;
        broken.items[0].mtime_ns = None;
        journal.save_operation(&broken).expect("save broken");

        let recovered = journal.recover_running().expect("recover");
        assert_eq!(recovered.len(), 1);
        let loaded = journal.load_operation(&op.id).expect("loaded");
        assert_eq!(loaded.status, OperationStatus::Interrupted);
        assert_eq!(loaded.items[0].state, ItemState::Moved);

        let undo =
            undo_operation(&op.id, &fx.paths, &AtomicBool::new(false), &mut |_| {}).expect("undo");
        assert_eq!(undo.status, OperationStatus::Completed);
        assert_eq!(fs::read(&source).expect("source"), b"hello");
    }

    #[test]
    fn undo_can_be_cancelled_between_items() {
        let fx = setup();
        for name in ["a.txt", "b.txt"] {
            let path = fx.parent.join(name);
            write_file(&path, b"data");
            set_mtime(&path, 1_600_000_000);
        }
        let settings = FolderSettings::new(&fx.parent);
        let op = run_sort(&fx, &settings);
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_for_progress = Arc::clone(&cancel);
        let undo = undo_operation(&op.id, &fx.paths, &cancel, &mut |progress| {
            if progress.done == 1 && progress.current.is_some() {
                cancel_for_progress.store(true, Ordering::Relaxed);
            }
        })
        .expect("undo");
        assert_eq!(undo.status, OperationStatus::Cancelled);
        let original = Journal::new(&fx.paths)
            .load_operation(&op.id)
            .expect("original");
        assert_eq!(original.status, OperationStatus::UndoPartial);
        let restored = original
            .items
            .iter()
            .filter(|i| i.state == ItemState::Undone)
            .count();
        assert_eq!(restored, 1);
        assert_eq!(
            original
                .items
                .iter()
                .filter(|i| i.state == ItemState::Moved)
                .count(),
            1
        );
    }

    #[test]
    fn undo_block_reason_reflects_operation_state() {
        let fx = setup();
        let source = fx.parent.join("a.txt");
        write_file(&source, b"x");
        set_mtime(&source, 1_600_000_000);
        let settings = FolderSettings::new(&fx.parent);
        let op = run_sort(&fx, &settings);
        assert_eq!(undo_block_reason(&op), None);

        let mut running = op.clone();
        running.status = OperationStatus::Running;
        assert_eq!(
            undo_block_reason(&running),
            Some(UndoBlockReason::StillRunning)
        );

        let undo =
            undo_operation(&op.id, &fx.paths, &AtomicBool::new(false), &mut |_| {}).expect("undo");
        assert_eq!(
            undo_block_reason(&undo),
            Some(UndoBlockReason::NotSortOperation)
        );
        let original = Journal::new(&fx.paths)
            .load_operation(&op.id)
            .expect("original");
        assert_eq!(
            undo_block_reason(&original),
            Some(UndoBlockReason::NothingToUndo)
        );
        assert!(undo_block_reason(&OperationRecord::new(
            "x".to_owned(),
            OperationKind::Sort,
            None,
            fx.parent.clone(),
            ConflictPolicy::Ask,
            Vec::new(),
        ))
        .is_some());
    }

    #[cfg(windows)]
    #[test]
    fn program_files_operations_select_only_restorable_sort_operations() {
        use crate::scan::EntryKind;

        let make = |id: &str, kind: OperationKind, parent: &str, state: ItemState| {
            let item = JournalItem {
                n: 1,
                source: std::path::PathBuf::from(r"C:\Program Files\Vendor\app.exe"),
                target: std::path::PathBuf::from(
                    r"C:\Program Files\Vendor\2026\01\01\Программы\app.exe",
                ),
                kind: EntryKind::File,
                size: 1,
                mtime_ns: None,
                state,
                error: None,
                backup: None,
                sha256: None,
                attachments: Vec::new(),
            };
            let mut op = OperationRecord::new(
                id.to_owned(),
                kind,
                None,
                std::path::PathBuf::from(parent),
                ConflictPolicy::Ask,
                vec![item],
            );
            op.status = OperationStatus::Completed;
            op
        };

        let legacy_pf = make(
            "20260101-000000-aaaa",
            OperationKind::Sort,
            r"C:\Program Files\Vendor",
            ItemState::Moved,
        );
        let legacy_x86 = make(
            "20260101-000000-bbbb",
            OperationKind::Sort,
            r"C:\Program Files (x86)\Vendor",
            ItemState::Moved,
        );
        let regular = make(
            "20260101-000000-cccc",
            OperationKind::Sort,
            r"D:\Downloads",
            ItemState::Moved,
        );
        let undone = make(
            "20260101-000000-dddd",
            OperationKind::Sort,
            r"C:\Program Files\Vendor",
            ItemState::Undone,
        );
        let undo_op = make(
            "20260101-000000-eeee",
            OperationKind::Undo,
            r"C:\Program Files\Vendor",
            ItemState::Moved,
        );
        let operations = vec![
            legacy_pf.clone(),
            legacy_x86.clone(),
            regular,
            undone,
            undo_op,
        ];
        let found = program_files_operations(&operations);
        let ids: Vec<&str> = found.iter().map(|op| op.id.as_str()).collect();
        assert_eq!(ids, vec![legacy_pf.id.as_str(), legacy_x86.id.as_str()]);
    }

    #[test]
    fn second_undo_reports_nothing_to_undo() {
        let fx = setup();
        let source = fx.parent.join("a.txt");
        write_file(&source, b"x");
        set_mtime(&source, 1_600_000_000);
        let settings = FolderSettings::new(&fx.parent);
        let op = run_sort(&fx, &settings);
        undo_operation(&op.id, &fx.paths, &AtomicBool::new(false), &mut |_| {})
            .expect("first undo");
        let second = undo_operation(&op.id, &fx.paths, &AtomicBool::new(false), &mut |_| {});
        assert!(matches!(second, Err(CoreError::InvalidInput(_))));
    }
}
