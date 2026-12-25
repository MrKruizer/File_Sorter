use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use chrono::{Local, SecondsFormat};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::config::ConflictPolicy;
use crate::error::CoreError;
use crate::fsutil::{atomic_write, file_mtime_ns, move_single};
use crate::paths::DataPaths;
use crate::scan::EntryKind;

pub const JOURNAL_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationKind {
    Sort,
    Undo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationStatus {
    Running,
    Completed,
    Partial,
    Failed,
    Cancelled,
    Interrupted,
    Undone,
    UndoPartial,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemState {
    Planned,
    Moving,
    Moved,
    Failed,
    Skipped,
    Cancelled,
    Undone,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupRecord {
    pub path: PathBuf,
    pub size: u64,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentRecord {
    pub source: PathBuf,
    pub target: PathBuf,
    pub size: u64,
    pub mtime_ns: Option<u64>,
    pub state: ItemState,
    pub error: Option<String>,
    pub backup: Option<BackupRecord>,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalItem {
    pub n: usize,
    pub source: PathBuf,
    pub target: PathBuf,
    pub kind: EntryKind,
    pub size: u64,
    pub mtime_ns: Option<u64>,
    pub state: ItemState,
    pub error: Option<String>,
    pub backup: Option<BackupRecord>,
    pub sha256: Option<String>,
    pub attachments: Vec<AttachmentRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationRecord {
    pub version: u32,
    pub id: String,
    pub kind: OperationKind,
    pub undo_of: Option<String>,
    pub parent: PathBuf,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub status: OperationStatus,
    pub policy: ConflictPolicy,
    pub items: Vec<JournalItem>,
}

pub fn timestamp_now() -> String {
    Local::now().to_rfc3339_opts(SecondsFormat::Millis, false)
}

impl OperationRecord {
    pub fn new(
        id: String,
        kind: OperationKind,
        undo_of: Option<String>,
        parent: PathBuf,
        policy: ConflictPolicy,
        items: Vec<JournalItem>,
    ) -> Self {
        Self {
            version: JOURNAL_VERSION,
            id,
            kind,
            undo_of,
            parent,
            started_at: timestamp_now(),
            finished_at: None,
            status: OperationStatus::Running,
            policy,
            items,
        }
    }
}

/// Persistent journal of sort/undo operations.
#[derive(Debug, Clone)]
pub struct Journal {
    dir: PathBuf,
}

impl Journal {
    pub fn new(paths: &DataPaths) -> Self {
        Self::at(paths.journal_dir())
    }

    pub fn at(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn op_path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    pub fn new_operation_id(&self) -> String {
        loop {
            let stamp = Local::now().format("%Y%m%d-%H%M%S");
            let suffix = &Uuid::new_v4().simple().to_string()[..4];
            let id = format!("{stamp}-{suffix}");
            if !self.op_path(&id).exists() {
                return id;
            }
        }
    }

    pub fn save_operation(&self, op: &OperationRecord) -> Result<(), CoreError> {
        fs::create_dir_all(&self.dir)?;
        let mut json = serde_json::to_string_pretty(op)
            .map_err(|err| CoreError::Journal(format!("cannot serialize operation: {err}")))?;
        json.push('\n');
        atomic_write(&self.op_path(&op.id), json.as_bytes(), false)?;
        Ok(())
    }

    pub fn load_operation(&self, id: &str) -> Result<OperationRecord, CoreError> {
        let path = self.op_path(id);
        let text = fs::read_to_string(&path)
            .map_err(|err| CoreError::Journal(format!("cannot read operation {id}: {err}")))?;
        serde_json::from_str(&text)
            .map_err(|err| CoreError::Journal(format!("cannot parse operation {id}: {err}")))
    }

    pub fn list_operations(&self) -> Result<Vec<OperationRecord>, CoreError> {
        if !self.dir.exists() {
            return Ok(Vec::new());
        }
        let mut operations = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if path.file_name().and_then(|n| n.to_str()) == Some("index.json") {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            if let Ok(op) = serde_json::from_str::<OperationRecord>(&text) {
                operations.push(op);
            }
        }
        operations.sort_by(|a, b| {
            b.started_at
                .cmp(&a.started_at)
                .then_with(|| b.id.cmp(&a.id))
        });
        Ok(operations)
    }
}

enum BackupReconcile {
    /// The backup record does not explain the state; use the normal checks.
    NotApplicable,
    /// The pre-move state was restored (or no backup move happened yet).
    RestoredPreState,
    /// The displaced target is in backup but could not be moved back.
    RestoreFailed,
}

fn reconcile_backup(
    source: &Path,
    target: &Path,
    backup: &mut Option<BackupRecord>,
) -> BackupReconcile {
    let Some(record) = backup.clone() else {
        return BackupReconcile::NotApplicable;
    };
    let source_exists = fs::symlink_metadata(source).is_ok();
    let target_exists = fs::symlink_metadata(target).is_ok();
    let backup_exists = fs::symlink_metadata(&record.path).is_ok();
    if !backup_exists && source_exists && target_exists {
        // Crash after the write-ahead record but before the backup move.
        *backup = None;
        return BackupReconcile::RestoredPreState;
    }
    if backup_exists && source_exists && !target_exists {
        let no_cancel = AtomicBool::new(false);
        if move_single(&record.path, target, &no_cancel).is_ok() {
            *backup = None;
            return BackupReconcile::RestoredPreState;
        }
        return BackupReconcile::RestoreFailed;
    }
    BackupReconcile::NotApplicable
}

/// Reconciles `Moving` items/attachments with the file system after a crash.
///
/// Returns true when the operation was changed and should be saved.
pub fn reconcile_operation(op: &mut OperationRecord) -> bool {
    let mut changed = false;
    for item in &mut op.items {
        if item.state == ItemState::Moving {
            match reconcile_backup(&item.source, &item.target, &mut item.backup) {
                BackupReconcile::RestoredPreState => {
                    item.state = ItemState::Planned;
                    item.error = None;
                    changed = true;
                }
                BackupReconcile::RestoreFailed => {
                    item.state = ItemState::Failed;
                    item.error = Some("backup_restore_failed".to_owned());
                    changed = true;
                }
                BackupReconcile::NotApplicable => {
                    let source_exists = fs::symlink_metadata(&item.source).is_ok();
                    let target_exists = fs::symlink_metadata(&item.target).is_ok();
                    match (source_exists, target_exists) {
                        (false, true) => {
                            item.state = ItemState::Moved;
                            if let Ok(meta) = fs::symlink_metadata(&item.target) {
                                if !meta.is_dir() {
                                    item.size = meta.len();
                                }
                                item.mtime_ns = file_mtime_ns(&meta);
                            }
                        }
                        (true, false) => {
                            item.state = ItemState::Planned;
                        }
                        (true, true) => {
                            item.state = ItemState::Failed;
                            item.error = Some("uncertain: both source and target exist".to_owned());
                        }
                        (false, false) => {
                            item.state = ItemState::Failed;
                            item.error = Some("lost: neither source nor target exists".to_owned());
                        }
                    }
                    changed = true;
                }
            }
        }
        for attachment in &mut item.attachments {
            if attachment.state == ItemState::Moving {
                match reconcile_backup(
                    &attachment.source,
                    &attachment.target,
                    &mut attachment.backup,
                ) {
                    BackupReconcile::RestoredPreState => {
                        attachment.state = ItemState::Planned;
                        attachment.error = None;
                        changed = true;
                    }
                    BackupReconcile::RestoreFailed => {
                        attachment.state = ItemState::Failed;
                        attachment.error = Some("backup_restore_failed".to_owned());
                        changed = true;
                    }
                    BackupReconcile::NotApplicable => {
                        let source_exists = fs::symlink_metadata(&attachment.source).is_ok();
                        let target_exists = fs::symlink_metadata(&attachment.target).is_ok();
                        match (source_exists, target_exists) {
                            (false, true) => {
                                attachment.state = ItemState::Moved;
                                if let Ok(meta) = fs::symlink_metadata(&attachment.target) {
                                    attachment.size = meta.len();
                                    attachment.mtime_ns = file_mtime_ns(&meta);
                                }
                            }
                            (true, false) => attachment.state = ItemState::Planned,
                            (true, true) => {
                                attachment.state = ItemState::Failed;
                                attachment.error =
                                    Some("uncertain: both source and target exist".to_owned());
                            }
                            (false, false) => {
                                attachment.state = ItemState::Failed;
                                attachment.error =
                                    Some("lost: neither source nor target exists".to_owned());
                            }
                        }
                        changed = true;
                    }
                }
            }
        }
    }

    if op.status == OperationStatus::Running {
        let any_moved = op.items.iter().any(|item| {
            item.state == ItemState::Moved
                || item
                    .attachments
                    .iter()
                    .any(|attachment| attachment.state == ItemState::Moved)
        });
        op.status = if any_moved {
            OperationStatus::Interrupted
        } else {
            OperationStatus::Failed
        };
        op.finished_at = Some(timestamp_now());
        changed = true;
    }
    changed
}

impl Journal {
    /// Reconciles all operations that have `Running` status or `Moving` items.
    pub fn recover_running(&self) -> Result<Vec<OperationRecord>, CoreError> {
        let mut recovered = Vec::new();
        for mut op in self.list_operations()? {
            let needs_check = op.status == OperationStatus::Running
                || op.items.iter().any(|item| {
                    item.state == ItemState::Moving
                        || item
                            .attachments
                            .iter()
                            .any(|a| a.state == ItemState::Moving)
                });
            if needs_check && reconcile_operation(&mut op) {
                self.save_operation(&op)?;
                recovered.push(op);
            }
        }
        Ok(recovered)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn sample_item(n: usize) -> JournalItem {
        JournalItem {
            n,
            source: PathBuf::from(format!("D:/Downloads/a{n}.txt")),
            target: PathBuf::from(format!(
                "D:/Downloads/2026/12/21/Текстовые документы/a{n}.txt"
            )),
            kind: EntryKind::File,
            size: 5,
            mtime_ns: None,
            state: ItemState::Planned,
            error: None,
            backup: None,
            sha256: None,
            attachments: Vec::new(),
        }
    }

    fn sample_op(id: &str) -> OperationRecord {
        OperationRecord::new(
            id.to_owned(),
            OperationKind::Sort,
            None,
            PathBuf::from("D:/Downloads"),
            ConflictPolicy::Ask,
            vec![sample_item(1)],
        )
    }

    #[test]
    fn save_load_and_list_operations() {
        let dir = tempfile::tempdir().expect("tempdir");
        let journal = Journal::at(dir.path());
        let mut first = sample_op("20261221-120000-aaaa");
        first.status = OperationStatus::Completed;
        first.finished_at = Some(timestamp_now());
        let second = sample_op("20261221-120100-bbbb");
        journal.save_operation(&first).expect("save first");
        journal.save_operation(&second).expect("save second");

        let loaded = journal.load_operation(&first.id).expect("load");
        assert_eq!(loaded, first);
        let list = journal.list_operations().expect("list");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, second.id, "newest first");

        let missing = journal.load_operation("missing");
        assert!(matches!(missing, Err(CoreError::Journal(_))));
    }

    #[test]
    fn new_ids_are_unique_and_short() {
        let dir = tempfile::tempdir().expect("tempdir");
        let journal = Journal::at(dir.path());
        let mut ids = std::collections::HashSet::new();
        for _ in 0..20 {
            let id = journal.new_operation_id();
            assert!(ids.insert(id.clone()), "duplicate id {id}");
            assert!(id.len() >= 20);
        }
    }

    #[test]
    fn list_ignores_corrupt_and_foreign_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let journal = Journal::at(dir.path());
        journal
            .save_operation(&sample_op("20261221-120000-aaaa"))
            .expect("save");
        fs::write(dir.path().join("broken.json"), "{not json").expect("write");
        fs::write(dir.path().join("notes.txt"), "hello").expect("write");
        fs::write(dir.path().join("index.json"), "{}").expect("write");
        let list = journal.list_operations().expect("list");
        assert_eq!(list.len(), 1);
    }

    #[test]
    fn reconcile_moving_item_with_target_present_becomes_moved() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("source.txt");
        let target = dir.path().join("target.txt");
        fs::write(&target, b"payload").expect("write target");
        let mut op = sample_op("20261221-120000-aaaa");
        op.status = OperationStatus::Running;
        op.items[0].source = source;
        op.items[0].target = target.clone();
        op.items[0].state = ItemState::Moving;
        assert!(reconcile_operation(&mut op));
        assert_eq!(op.items[0].state, ItemState::Moved);
        assert_eq!(op.status, OperationStatus::Interrupted);
        assert_eq!(op.items[0].size, 7);
        let mtime = fs::metadata(&target)
            .expect("meta")
            .modified()
            .expect("mtime");
        let expected = mtime.duration_since(UNIX_EPOCH).expect("epoch").as_nanos() as u64;
        assert_eq!(op.items[0].mtime_ns, Some(expected));
    }

    #[test]
    fn reconcile_moving_item_with_source_present_returns_to_planned() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("source.txt");
        let target = dir.path().join("target.txt");
        fs::write(&source, b"payload").expect("write source");
        let mut op = sample_op("20261221-120000-aaaa");
        op.items[0].source = source;
        op.items[0].target = target;
        op.items[0].state = ItemState::Moving;
        assert!(reconcile_operation(&mut op));
        assert_eq!(op.items[0].state, ItemState::Planned);
        assert_eq!(op.status, OperationStatus::Failed);
    }

    #[test]
    fn reconcile_both_existing_marks_uncertain_failed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("source.txt");
        let target = dir.path().join("target.txt");
        fs::write(&source, b"a").expect("write source");
        fs::write(&target, b"b").expect("write target");
        let mut op = sample_op("20261221-120000-aaaa");
        op.items[0].source = source;
        op.items[0].target = target;
        op.items[0].state = ItemState::Moving;
        assert!(reconcile_operation(&mut op));
        assert_eq!(op.items[0].state, ItemState::Failed);
        assert!(op.items[0]
            .error
            .as_deref()
            .is_some_and(|e| e.contains("uncertain")));
    }

    #[test]
    fn reconcile_restores_backup_when_target_was_displaced() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("source.txt");
        let target = dir.path().join("target.txt");
        let backup_path = dir.path().join("backup.txt");
        fs::write(&source, b"new").expect("write source");
        fs::write(&backup_path, b"old").expect("write backup");
        let mut op = sample_op("20261221-120000-aaaa");
        op.items[0].source = source.clone();
        op.items[0].target = target.clone();
        op.items[0].state = ItemState::Moving;
        op.items[0].backup = Some(BackupRecord {
            path: backup_path.clone(),
            size: 3,
            sha256: None,
        });
        assert!(reconcile_operation(&mut op));
        assert_eq!(op.items[0].state, ItemState::Planned);
        assert!(op.items[0].backup.is_none());
        assert_eq!(fs::read(&target).expect("target restored"), b"old");
        assert_eq!(fs::read(&source).expect("source untouched"), b"new");
        assert!(!backup_path.exists());
    }

    #[test]
    fn reconcile_clears_backup_record_when_backup_move_never_happened() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("source.txt");
        let target = dir.path().join("target.txt");
        let backup_path = dir.path().join("missing-backup.txt");
        fs::write(&source, b"new").expect("write source");
        fs::write(&target, b"old").expect("write target");
        let mut op = sample_op("20261221-120000-aaaa");
        op.items[0].source = source;
        op.items[0].target = target.clone();
        op.items[0].state = ItemState::Moving;
        op.items[0].backup = Some(BackupRecord {
            path: backup_path,
            size: 3,
            sha256: None,
        });
        assert!(reconcile_operation(&mut op));
        assert_eq!(op.items[0].state, ItemState::Planned);
        assert!(op.items[0].backup.is_none());
        assert_eq!(fs::read(&target).expect("target untouched"), b"old");
    }

    #[test]
    fn recover_running_saves_changes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let journal = Journal::at(dir.path());
        let target = dir.path().join("target.txt");
        fs::write(&target, b"x").expect("write target");
        let mut op = sample_op("20261221-120000-aaaa");
        op.items[0].source = dir.path().join("missing-source.txt");
        op.items[0].target = target;
        op.items[0].state = ItemState::Moving;
        journal.save_operation(&op).expect("save");
        let recovered = journal.recover_running().expect("recover");
        assert_eq!(recovered.len(), 1);
        let loaded = journal.load_operation(&op.id).expect("load");
        assert_eq!(loaded.items[0].state, ItemState::Moved);
        assert_eq!(loaded.status, OperationStatus::Interrupted);
    }

    #[test]
    fn recover_running_keeps_finished_operations_untouched() {
        let dir = tempfile::tempdir().expect("tempdir");
        let journal = Journal::at(dir.path());
        let mut op = sample_op("20261221-120000-aaaa");
        op.status = OperationStatus::Completed;
        op.items[0].state = ItemState::Moved;
        journal.save_operation(&op).expect("save");
        let recovered = journal.recover_running().expect("recover");
        assert!(recovered.is_empty());
        let loaded = journal.load_operation(&op.id).expect("load");
        assert_eq!(loaded, op);
    }

    #[test]
    fn mtime_helper_is_some_for_existing_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("a.txt");
        fs::write(&file, b"x").expect("write");
        let meta = fs::metadata(&file).expect("meta");
        assert!(file_mtime_ns(&meta).is_some());
        let _ = SystemTime::now();
    }
}
