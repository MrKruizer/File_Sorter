use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::config::ConflictPolicy;
use crate::error::CoreError;
use crate::fsutil::{file_mtime_ns, move_single, sha256_file};
use crate::journal::{
    timestamp_now, AttachmentRecord, BackupRecord, ItemState, Journal, JournalItem, OperationKind,
    OperationRecord, OperationStatus,
};
use crate::paths::DataPaths;
use crate::plan::{PlanItem, Resolution, SortPlan};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecProgress {
    pub done: usize,
    pub total: usize,
    pub current: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemOutcome {
    Moved,
    Failed,
    Cancelled,
}

fn path_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn mark_planned_cancelled(item: &mut JournalItem) {
    if item.state == ItemState::Planned {
        item.state = ItemState::Cancelled;
    }
    for attachment in &mut item.attachments {
        if attachment.state == ItemState::Planned {
            attachment.state = ItemState::Cancelled;
        }
    }
}

fn plan_to_journal_items(plan: &SortPlan) -> Vec<JournalItem> {
    plan.items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let is_move = item.is_move();
            let (state, error) = if is_move {
                (ItemState::Planned, None)
            } else {
                (
                    ItemState::Skipped,
                    Some(
                        item.skip_reason
                            .map(|reason| reason.code().to_owned())
                            .unwrap_or_else(|| "skipped".to_owned()),
                    ),
                )
            };
            let attachments = item
                .attachments
                .iter()
                .map(|attachment| AttachmentRecord {
                    source: attachment.source.clone(),
                    target: attachment.target.clone(),
                    size: attachment.size,
                    mtime_ns: None,
                    state: if is_move {
                        ItemState::Planned
                    } else {
                        ItemState::Skipped
                    },
                    error: None,
                    backup: None,
                    sha256: None,
                })
                .collect();
            JournalItem {
                n: index + 1,
                source: item.source.clone(),
                target: item
                    .final_target
                    .clone()
                    .unwrap_or_else(|| item.target.clone()),
                kind: item.kind,
                size: item.size,
                mtime_ns: None,
                state,
                error,
                backup: None,
                sha256: None,
                attachments,
            }
        })
        .collect()
}

fn backup_record_mut(
    op: &mut OperationRecord,
    item_idx: usize,
    attachment_idx: Option<usize>,
) -> &mut Option<BackupRecord> {
    match attachment_idx {
        Some(index) => &mut op.items[item_idx].attachments[index].backup,
        None => &mut op.items[item_idx].backup,
    }
}

/// Computes the backup path/metadata and writes `BackupRecord` to the journal
/// *before* the displaced target is moved (write-ahead).
fn write_backup_record(
    op: &mut OperationRecord,
    item_idx: usize,
    attachment_idx: Option<usize>,
    target: &Path,
    paths: &DataPaths,
    journal: &Journal,
    cancel: &AtomicBool,
) -> Result<BackupRecord, CoreError> {
    let backup_dir = paths.backups_dir().join(&op.id);
    fs::create_dir_all(&backup_dir)?;
    let base = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "target".to_owned());
    let file_name = match attachment_idx {
        Some(index) => format!("{}-att{}-{}", op.items[item_idx].n, index + 1, base),
        None => format!("{}-{}", op.items[item_idx].n, base),
    };
    let backup_path = backup_dir.join(file_name);
    let meta = fs::symlink_metadata(target)?;
    let is_dir = meta.is_dir();
    let size = if is_dir { 0 } else { meta.len() };
    let sha256 = if is_dir {
        None
    } else {
        Some(sha256_file(target, cancel)?)
    };
    let record = BackupRecord {
        path: backup_path,
        size,
        sha256,
    };
    *backup_record_mut(op, item_idx, attachment_idx) = Some(record.clone());
    if let Err(err) = journal.save_operation(op) {
        *backup_record_mut(op, item_idx, attachment_idx) = None;
        return Err(err);
    }
    Ok(record)
}

fn move_backup_target(
    op: &mut OperationRecord,
    item_idx: usize,
    attachment_idx: Option<usize>,
    target: &Path,
    record: &BackupRecord,
    journal: &Journal,
    cancel: &AtomicBool,
) -> Result<BackupRecord, CoreError> {
    match move_single(target, &record.path, cancel) {
        Ok(outcome) => {
            let meta = fs::symlink_metadata(&record.path).ok();
            let is_dir = meta.as_ref().is_some_and(|meta| meta.is_dir());
            let size = if is_dir {
                0
            } else {
                meta.as_ref().map(|meta| meta.len()).unwrap_or(outcome.size)
            };
            let updated = BackupRecord {
                path: record.path.clone(),
                size,
                sha256: outcome.sha256.or_else(|| record.sha256.clone()),
            };
            *backup_record_mut(op, item_idx, attachment_idx) = Some(updated.clone());
            journal.save_operation(op)?;
            Ok(updated)
        }
        Err(err) => {
            let backup_exists = path_exists(&record.path);
            let target_exists = path_exists(target);
            let mut keep_record = false;
            if backup_exists && !target_exists {
                // The move may have partially succeeded (for example the
                // source removal failed). Try to put the target back so the
                // failed operation leaves the pre-state intact.
                let no_cancel = AtomicBool::new(false);
                if move_single(&record.path, target, &no_cancel).is_err() {
                    keep_record = true;
                }
            }
            if !keep_record {
                *backup_record_mut(op, item_idx, attachment_idx) = None;
                let _ = journal.save_operation(op);
            }
            Err(err)
        }
    }
}

fn backup_target(
    op: &mut OperationRecord,
    item_idx: usize,
    attachment_idx: Option<usize>,
    target: &Path,
    paths: &DataPaths,
    journal: &Journal,
    cancel: &AtomicBool,
) -> Result<BackupRecord, CoreError> {
    let record = write_backup_record(op, item_idx, attachment_idx, target, paths, journal, cancel)?;
    move_backup_target(
        op,
        item_idx,
        attachment_idx,
        target,
        &record,
        journal,
        cancel,
    )
}

fn execute_item(
    op: &mut OperationRecord,
    idx: usize,
    plan_item: &PlanItem,
    paths: &DataPaths,
    journal: &Journal,
    cancel: &AtomicBool,
) -> Result<ItemOutcome, CoreError> {
    let target = plan_item
        .final_target
        .clone()
        .ok_or_else(|| CoreError::InvalidInput(format!("item {} has no target", plan_item.name)))?;
    let resolution = plan_item.resolution;

    op.items[idx].state = ItemState::Moving;
    journal.save_operation(op)?;

    if let Some(parent) = target.parent() {
        if let Err(err) = fs::create_dir_all(parent) {
            op.items[idx].state = ItemState::Failed;
            op.items[idx].error = Some(err.to_string());
            journal.save_operation(op)?;
            return Ok(ItemOutcome::Failed);
        }
    }

    if resolution == Resolution::Overwrite && path_exists(&target) {
        match backup_target(op, idx, None, &target, paths, journal, cancel) {
            Ok(_) => {}
            Err(CoreError::Cancelled) => {
                op.items[idx].state = ItemState::Cancelled;
                journal.save_operation(op)?;
                return Ok(ItemOutcome::Cancelled);
            }
            Err(err) => {
                op.items[idx].state = ItemState::Failed;
                op.items[idx].error = Some(format!("backup failed: {err}"));
                journal.save_operation(op)?;
                return Ok(ItemOutcome::Failed);
            }
        }
    }

    match move_single(&plan_item.source, &target, cancel) {
        Ok(outcome) => {
            let meta = fs::symlink_metadata(&target).ok();
            let is_dir = meta.as_ref().is_some_and(|meta| meta.is_dir());
            op.items[idx].state = ItemState::Moved;
            op.items[idx].size = if is_dir {
                0
            } else {
                meta.as_ref().map(|meta| meta.len()).unwrap_or(outcome.size)
            };
            op.items[idx].mtime_ns = meta.as_ref().and_then(file_mtime_ns);
            op.items[idx].sha256 = outcome.sha256;
            op.items[idx].error = None;
            journal.save_operation(op)?;
        }
        Err(CoreError::Cancelled) => {
            op.items[idx].state = ItemState::Cancelled;
            journal.save_operation(op)?;
            return Ok(ItemOutcome::Cancelled);
        }
        Err(err) => {
            op.items[idx].state = ItemState::Failed;
            op.items[idx].error = Some(err.to_string());
            if let Some(backup) = op.items[idx].backup.clone() {
                if !path_exists(&target) {
                    let no_cancel = AtomicBool::new(false);
                    if move_single(&backup.path, &target, &no_cancel).is_ok() {
                        op.items[idx].backup = None;
                    }
                }
            }
            journal.save_operation(op)?;
            return Ok(ItemOutcome::Failed);
        }
    }

    let attachment_count = op.items[idx].attachments.len();
    for attachment_idx in 0..attachment_count {
        if cancel.load(Ordering::Relaxed) {
            for attachment in op.items[idx].attachments.iter_mut().skip(attachment_idx) {
                if attachment.state == ItemState::Planned {
                    attachment.state = ItemState::Cancelled;
                }
            }
            journal.save_operation(op)?;
            return Ok(ItemOutcome::Cancelled);
        }
        op.items[idx].attachments[attachment_idx].state = ItemState::Moving;
        journal.save_operation(op)?;

        let attachment_target = op.items[idx].attachments[attachment_idx].target.clone();
        let attachment_source = op.items[idx].attachments[attachment_idx].source.clone();
        if let Some(parent) = attachment_target.parent() {
            if let Err(err) = fs::create_dir_all(parent) {
                op.items[idx].attachments[attachment_idx].state = ItemState::Failed;
                op.items[idx].attachments[attachment_idx].error = Some(err.to_string());
                journal.save_operation(op)?;
                continue;
            }
        }
        if resolution == Resolution::Overwrite && path_exists(&attachment_target) {
            match backup_target(
                op,
                idx,
                Some(attachment_idx),
                &attachment_target,
                paths,
                journal,
                cancel,
            ) {
                Ok(_) => {}
                Err(CoreError::Cancelled) => {
                    op.items[idx].attachments[attachment_idx].state = ItemState::Cancelled;
                    for attachment in op.items[idx]
                        .attachments
                        .iter_mut()
                        .skip(attachment_idx + 1)
                    {
                        if attachment.state == ItemState::Planned {
                            attachment.state = ItemState::Cancelled;
                        }
                    }
                    journal.save_operation(op)?;
                    return Ok(ItemOutcome::Cancelled);
                }
                Err(err) => {
                    op.items[idx].attachments[attachment_idx].state = ItemState::Failed;
                    op.items[idx].attachments[attachment_idx].error =
                        Some(format!("backup failed: {err}"));
                    journal.save_operation(op)?;
                    continue;
                }
            }
        }
        match move_single(&attachment_source, &attachment_target, cancel) {
            Ok(outcome) => {
                let meta = fs::symlink_metadata(&attachment_target).ok();
                let attachment = &mut op.items[idx].attachments[attachment_idx];
                attachment.state = ItemState::Moved;
                attachment.size = meta.as_ref().map(|meta| meta.len()).unwrap_or(outcome.size);
                attachment.mtime_ns = meta.as_ref().and_then(file_mtime_ns);
                attachment.sha256 = outcome.sha256;
                attachment.error = None;
                journal.save_operation(op)?;
            }
            Err(CoreError::Cancelled) => {
                op.items[idx].attachments[attachment_idx].state = ItemState::Cancelled;
                for attachment in op.items[idx]
                    .attachments
                    .iter_mut()
                    .skip(attachment_idx + 1)
                {
                    if attachment.state == ItemState::Planned {
                        attachment.state = ItemState::Cancelled;
                    }
                }
                journal.save_operation(op)?;
                return Ok(ItemOutcome::Cancelled);
            }
            Err(err) => {
                let attachment = &mut op.items[idx].attachments[attachment_idx];
                attachment.state = ItemState::Failed;
                attachment.error = Some(err.to_string());
                if let Some(backup) = attachment.backup.clone() {
                    if !path_exists(&attachment_target) {
                        let no_cancel = AtomicBool::new(false);
                        if move_single(&backup.path, &attachment_target, &no_cancel).is_ok() {
                            attachment.backup = None;
                        }
                    }
                }
                journal.save_operation(op)?;
            }
        }
    }

    Ok(ItemOutcome::Moved)
}

/// Executes a resolved plan, writing the journal before every move.
///
/// `progress` is called before each item and once at the end; it may set
/// `cancel` to stop between items.
pub fn execute_plan(
    plan: &SortPlan,
    paths: &DataPaths,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(ExecProgress),
) -> Result<OperationRecord, CoreError> {
    if plan.pending_conflicts() > 0 {
        return Err(CoreError::InvalidInput(format!(
            "plan has {} unresolved conflict(s)",
            plan.pending_conflicts()
        )));
    }
    if plan.has_pending_path_warning() {
        return Err(CoreError::InvalidInput(
            "plan has an unresolved PATH warning".to_owned(),
        ));
    }
    let journal = Journal::new(paths);
    let mut op = OperationRecord::new(
        journal.new_operation_id(),
        OperationKind::Sort,
        None,
        plan.parent.clone(),
        plan.policy,
        plan_to_journal_items(plan),
    );
    journal.save_operation(&op)?;

    let total = plan.items.len();
    let mut processed = 0usize;
    let mut cancelled = false;

    for (idx, plan_item) in plan.items.iter().enumerate() {
        if cancelled {
            break;
        }
        progress(ExecProgress {
            done: processed,
            total,
            current: Some(plan_item.name.clone()),
        });
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            for item in op.items.iter_mut().skip(idx) {
                mark_planned_cancelled(item);
            }
            journal.save_operation(&op)?;
            break;
        }
        if !plan_item.is_move() {
            processed += 1;
            continue;
        }
        match execute_item(&mut op, idx, plan_item, paths, &journal, cancel)? {
            ItemOutcome::Moved | ItemOutcome::Failed => {
                processed += 1;
            }
            ItemOutcome::Cancelled => {
                cancelled = true;
                processed += 1;
                for item in op.items.iter_mut().skip(idx + 1) {
                    mark_planned_cancelled(item);
                }
                journal.save_operation(&op)?;
                break;
            }
        }
    }

    let any_moved = op.items.iter().any(|item| {
        item.state == ItemState::Moved
            || item
                .attachments
                .iter()
                .any(|attachment| attachment.state == ItemState::Moved)
    });
    let any_failed = op.items.iter().any(|item| {
        item.state == ItemState::Failed
            || item
                .attachments
                .iter()
                .any(|attachment| attachment.state == ItemState::Failed)
    });
    op.status = if cancelled {
        OperationStatus::Cancelled
    } else if any_failed {
        if any_moved {
            OperationStatus::Partial
        } else {
            OperationStatus::Failed
        }
    } else {
        OperationStatus::Completed
    };
    op.finished_at = Some(timestamp_now());
    journal.save_operation(&op)?;
    progress(ExecProgress {
        done: processed,
        total,
        current: None,
    });
    Ok(op)
}

/// Returns true when the policy allows an overwrite without asking the user.
pub fn overwrite_allowed(policy: ConflictPolicy) -> bool {
    policy == ConflictPolicy::Overwrite
}

#[cfg(test)]
mod tests {
    #![allow(deprecated)]

    use super::*;
    use crate::config::{ConflictPolicy, FolderSettings};
    use crate::path_guard::PathGuard;
    use crate::plan::{build_plan, ConflictChoice};
    use std::fs::File;
    use std::io::Write;
    use std::sync::Arc;
    use std::time::{Duration, UNIX_EPOCH};

    fn safe_tempdir() -> tempfile::TempDir {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp");
        fs::create_dir_all(&base).expect("create test temp base");
        let base = dunce::canonicalize(&base).expect("canonical test temp base");
        tempfile::Builder::new()
            .prefix("sorter-exec-")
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

    #[test]
    fn execute_moves_files_folders_and_attachments() {
        let fx = setup();
        let a = fx.parent.join("a.txt");
        write_file(&a, b"hello");
        set_mtime(&a, 1_600_000_000);
        let report = fx.parent.join("Report.docx");
        write_file(&report, b"doc");
        set_mtime(&report, 1_600_000_000);
        write_file(&fx.parent.join("~$Report.docx"), b"lock");
        let folder = fx.parent.join("sub");
        fs::create_dir(&folder).expect("mkdir");
        write_file(&folder.join("inner.txt"), b"inner");
        set_mtime(&folder, 1_600_000_000);
        write_file(&fx.parent.join("Thumbs.db"), b"sys");

        let settings = FolderSettings::new(&fx.parent);
        let plan = build_plan(&fx.parent, &settings, &fx.guard).expect("plan");
        let cancel = AtomicBool::new(false);
        let op = execute_plan(&plan, &fx.paths, &cancel, &mut |_| {}).expect("execute");

        assert_eq!(op.status, OperationStatus::Completed);
        let docs = day_dir(&fx.parent, "Текстовые документы");
        assert_eq!(fs::read(docs.join("a.txt")).expect("a target"), b"hello");
        assert!(!a.exists());
        assert_eq!(fs::read(docs.join("Report.docx")).expect("report"), b"doc");
        assert_eq!(fs::read(docs.join("~$Report.docx")).expect("temp"), b"lock");
        assert!(!report.exists());
        assert!(!fx.parent.join("~$Report.docx").exists());
        let moved_folder = fx.parent.join("2020/09/13/Папки/sub");
        assert_eq!(
            fs::read(moved_folder.join("inner.txt")).expect("inner"),
            b"inner"
        );
        assert!(!folder.exists());
        assert!(
            fx.parent.join("Thumbs.db").exists(),
            "skipped system file stays"
        );

        let journal = Journal::new(&fx.paths);
        let loaded = journal.load_operation(&op.id).expect("load op");
        assert_eq!(loaded, op);
        assert_eq!(
            loaded.items.len(),
            3,
            "only scanned candidates are journaled; Thumbs.db is in plan.skipped"
        );
        assert!(plan
            .skipped
            .iter()
            .any(|skipped| skipped.name == "Thumbs.db"));
    }

    #[test]
    fn rename_policy_moves_to_renamed_target() {
        let fx = setup();
        let source = fx.parent.join("a.txt");
        write_file(&source, b"new");
        set_mtime(&source, 1_600_000_000);
        let docs = day_dir(&fx.parent, "Текстовые документы");
        write_file(&docs.join("a.txt"), b"old");
        let mut settings = FolderSettings::new(&fx.parent);
        settings.conflict_policy = ConflictPolicy::Rename;
        let plan = build_plan(&fx.parent, &settings, &fx.guard).expect("plan");
        let op =
            execute_plan(&plan, &fx.paths, &AtomicBool::new(false), &mut |_| {}).expect("execute");
        assert_eq!(op.status, OperationStatus::Completed);
        assert_eq!(fs::read(docs.join("a.txt")).expect("old"), b"old");
        assert_eq!(fs::read(docs.join("a (1).txt")).expect("new"), b"new");
        assert!(!source.exists());
    }

    #[test]
    fn overwrite_policy_backs_up_existing_target() {
        let fx = setup();
        let source = fx.parent.join("a.txt");
        write_file(&source, b"new");
        set_mtime(&source, 1_600_000_000);
        let docs = day_dir(&fx.parent, "Текстовые документы");
        write_file(&docs.join("a.txt"), b"old");
        let mut settings = FolderSettings::new(&fx.parent);
        settings.conflict_policy = ConflictPolicy::Overwrite;
        let plan = build_plan(&fx.parent, &settings, &fx.guard).expect("plan");
        let op =
            execute_plan(&plan, &fx.paths, &AtomicBool::new(false), &mut |_| {}).expect("execute");
        assert_eq!(op.status, OperationStatus::Completed);
        assert_eq!(fs::read(docs.join("a.txt")).expect("new"), b"new");
        let backup = op.items[0].backup.as_ref().expect("backup record");
        assert_eq!(backup.size, 3);
        assert_eq!(fs::read(&backup.path).expect("backup"), b"old");
        assert!(backup.path.starts_with(fx.paths.backups_dir()));
        let expected_old = sha256_file(&backup.path, &AtomicBool::new(false)).expect("hash old");
        assert_eq!(backup.sha256.as_deref(), Some(expected_old.as_str()));
        let expected_new =
            sha256_file(&docs.join("a.txt"), &AtomicBool::new(false)).expect("hash new");
        assert_eq!(op.items[0].sha256.as_deref(), Some(expected_new.as_str()));
    }

    #[test]
    fn backup_record_is_written_before_displaced_target_moves() {
        let fx = setup();
        let source = fx.parent.join("a.txt");
        write_file(&source, b"new");
        set_mtime(&source, 1_600_000_000);
        let docs = day_dir(&fx.parent, "Текстовые документы");
        let target = docs.join("a.txt");
        write_file(&target, b"old");
        let mut settings = FolderSettings::new(&fx.parent);
        settings.conflict_policy = ConflictPolicy::Overwrite;
        let plan = build_plan(&fx.parent, &settings, &fx.guard).expect("plan");
        let journal = Journal::new(&fx.paths);
        let mut op = OperationRecord::new(
            journal.new_operation_id(),
            OperationKind::Sort,
            None,
            fx.parent.clone(),
            ConflictPolicy::Overwrite,
            plan_to_journal_items(&plan),
        );
        let item_idx = plan
            .items
            .iter()
            .position(|item| item.name == "a.txt")
            .expect("a item");
        let cancel = AtomicBool::new(false);
        let record = write_backup_record(
            &mut op, item_idx, None, &target, &fx.paths, &journal, &cancel,
        )
        .expect("write-ahead backup record");
        assert!(
            target.exists(),
            "BackupRecord must be journaled before the target is moved"
        );
        assert!(!record.path.exists());
        assert_eq!(
            record.sha256.as_deref(),
            Some(sha256_file(&target, &cancel).expect("hash old").as_str())
        );
        let loaded = journal.load_operation(&op.id).expect("journaled op");
        assert_eq!(
            loaded.items[item_idx]
                .backup
                .as_ref()
                .map(|backup| &backup.path),
            Some(&record.path),
            "journal contains the backup path before the move"
        );

        let moved =
            move_backup_target(&mut op, item_idx, None, &target, &record, &journal, &cancel)
                .expect("move to backup");
        assert!(!target.exists());
        assert_eq!(fs::read(&moved.path).expect("backup"), b"old");
        assert_eq!(moved.sha256, record.sha256);
    }

    #[test]
    fn overwrite_failure_restores_backup_and_clears_record() {
        let fx = setup();
        let source = fx.parent.join("a.txt");
        write_file(&source, b"new");
        set_mtime(&source, 1_600_000_000);
        let docs = day_dir(&fx.parent, "Текстовые документы");
        let target = docs.join("a.txt");
        write_file(&target, b"old");
        let mut settings = FolderSettings::new(&fx.parent);
        settings.conflict_policy = ConflictPolicy::Overwrite;
        let plan = build_plan(&fx.parent, &settings, &fx.guard).expect("plan");
        fs::remove_file(&source).expect("remove source before execute");
        let op =
            execute_plan(&plan, &fx.paths, &AtomicBool::new(false), &mut |_| {}).expect("execute");
        assert_eq!(op.status, OperationStatus::Failed);
        assert_eq!(op.items[0].state, ItemState::Failed);
        assert!(op.items[0].backup.is_none());
        assert_eq!(fs::read(&target).expect("target restored"), b"old");
    }

    #[test]
    fn pending_conflicts_are_rejected_before_journaling() {
        let fx = setup();
        let source = fx.parent.join("a.txt");
        write_file(&source, b"new");
        set_mtime(&source, 1_600_000_000);
        let docs = day_dir(&fx.parent, "Текстовые документы");
        write_file(&docs.join("a.txt"), b"old");
        let settings = FolderSettings::new(&fx.parent);
        let plan = build_plan(&fx.parent, &settings, &fx.guard).expect("plan");
        let err = execute_plan(&plan, &fx.paths, &AtomicBool::new(false), &mut |_| {})
            .expect_err("pending");
        assert!(matches!(err, CoreError::InvalidInput(_)));
        assert!(Journal::new(&fx.paths)
            .list_operations()
            .expect("list")
            .is_empty());
    }

    #[test]
    fn ask_conflict_resolved_in_plan_is_executed() {
        let fx = setup();
        let source = fx.parent.join("a.txt");
        write_file(&source, b"new");
        set_mtime(&source, 1_600_000_000);
        let docs = day_dir(&fx.parent, "Текстовые документы");
        write_file(&docs.join("a.txt"), b"old");
        let settings = FolderSettings::new(&fx.parent);
        let mut plan = build_plan(&fx.parent, &settings, &fx.guard).expect("plan");
        let index = plan
            .items
            .iter()
            .position(|i| i.name == "a.txt")
            .expect("item");
        plan.resolve_conflict(index, ConflictChoice::Skip, false)
            .expect("resolve");
        let op =
            execute_plan(&plan, &fx.paths, &AtomicBool::new(false), &mut |_| {}).expect("execute");
        assert_eq!(op.status, OperationStatus::Completed);
        assert_eq!(op.items[index].state, ItemState::Skipped);
        assert!(source.exists());
        assert_eq!(fs::read(docs.join("a.txt")).expect("old"), b"old");
    }

    #[test]
    fn cancel_between_items_leaves_consistent_journal() {
        let fx = setup();
        for name in ["a.txt", "b.txt"] {
            let path = fx.parent.join(name);
            write_file(&path, b"data");
            set_mtime(&path, 1_600_000_000);
        }
        let settings = FolderSettings::new(&fx.parent);
        let plan = build_plan(&fx.parent, &settings, &fx.guard).expect("plan");
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_for_progress = Arc::clone(&cancel);
        let op = execute_plan(&plan, &fx.paths, &cancel, &mut |progress| {
            if progress.done == 1 && progress.current.is_some() {
                cancel_for_progress.store(true, Ordering::Relaxed);
            }
        })
        .expect("execute");
        assert_eq!(op.status, OperationStatus::Cancelled);
        let moved = op
            .items
            .iter()
            .filter(|i| i.state == ItemState::Moved)
            .count();
        let cancelled = op
            .items
            .iter()
            .filter(|i| i.state == ItemState::Cancelled)
            .count();
        assert_eq!(moved, 1);
        assert_eq!(cancelled, 1);
        let docs = day_dir(&fx.parent, "Текстовые документы");
        assert_eq!(fs::read(docs.join("a.txt")).expect("a"), b"data");
        assert!(
            fx.parent.join("b.txt").exists(),
            "second item was not moved"
        );
    }

    #[test]
    fn unresolved_path_warning_blocks_execution() {
        let fx = setup();
        let file = fx.parent.join("tool.exe");
        write_file(&file, b"exe");
        set_mtime(&file, 1_600_000_000);
        let sub = fx.parent.join("bin");
        fs::create_dir(&sub).expect("mkdir");
        write_file(&sub.join("inner.txt"), b"x");

        let settings = FolderSettings::new(&fx.parent);
        let entries = vec![sub.clone()];
        let mut plan =
            crate::plan::build_plan_with_path_entries(&fx.parent, &settings, &fx.guard, &entries)
                .expect("plan");
        assert!(plan.has_pending_path_warning());
        let err = execute_plan(&plan, &fx.paths, &AtomicBool::new(false), &mut |_| {})
            .expect_err("must be blocked until the warning is resolved");
        assert!(matches!(err, CoreError::InvalidInput(_)));
        assert!(file.exists());

        plan.resolve_path_warning(true);
        let op =
            execute_plan(&plan, &fx.paths, &AtomicBool::new(false), &mut |_| {}).expect("execute");
        assert_eq!(op.status, OperationStatus::Completed);
        assert!(sub.exists(), "protected PATH folder must stay in place");
        assert!(!file.exists(), "unprotected file was moved");
    }

    #[test]
    fn missing_source_fails_item_and_continues() {
        let fx = setup();
        for name in ["a.txt", "b.txt"] {
            let path = fx.parent.join(name);
            write_file(&path, b"data");
            set_mtime(&path, 1_600_000_000);
        }
        let settings = FolderSettings::new(&fx.parent);
        let plan = build_plan(&fx.parent, &settings, &fx.guard).expect("plan");
        fs::remove_file(fx.parent.join("a.txt")).expect("remove source");
        let op =
            execute_plan(&plan, &fx.paths, &AtomicBool::new(false), &mut |_| {}).expect("execute");
        assert_eq!(op.status, OperationStatus::Partial);
        let a = op
            .items
            .iter()
            .find(|i| i.source.ends_with("a.txt"))
            .expect("a");
        assert_eq!(a.state, ItemState::Failed);
        let b = op
            .items
            .iter()
            .find(|i| i.source.ends_with("b.txt"))
            .expect("b");
        assert_eq!(b.state, ItemState::Moved);
        assert_eq!(
            fs::read(day_dir(&fx.parent, "Текстовые документы").join("b.txt")).expect("b"),
            b"data"
        );
    }
}
