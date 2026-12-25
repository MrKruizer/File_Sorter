//! Batch sorting across several saved parent folders (T-026).
//!
//! Each folder gets its own independent [`SortPlan`] and its own journal
//! operation when executed. Analysis errors for a folder are kept in the batch
//! entry so the UI can show them without blocking the other folders. Execution
//! always performs a global preflight (unresolved conflicts, PATH warnings and
//! `PathGuard`) before moving anything.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{Local, SecondsFormat};
use uuid::Uuid;

use crate::config::{AppConfig, FolderSettings};
use crate::error::CoreError;
use crate::execute::{execute_plan, ExecProgress};
use crate::journal::{OperationRecord, OperationStatus};
use crate::path_guard::{current_path_entries, PathGuard};
use crate::paths::{normalize_path, path_key, DataPaths};
use crate::plan::{
    build_plan_with_path_entries_progress, ConflictChoice, PlanItem, PlanSummary, Resolution,
    SortPlan,
};
use crate::scan::ScanProgress;

/// Per-folder analysis error in a batch plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchFolderError {
    /// The folder is blocked by `PathGuard` (reason is the stable `block_*` code).
    Blocked { path: PathBuf, reason: String },
    /// The folder does not exist or is not a directory.
    Missing,
    /// Any other planning error (serialized for the UI and logs).
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct BatchFolderEntry {
    pub folder: PathBuf,
    pub result: Result<SortPlan, BatchFolderError>,
}

/// A set of independent per-folder plans with common review helpers.
#[derive(Debug, Clone)]
pub struct BatchSortPlan {
    pub id: Uuid,
    pub created_at: String,
    pub entries: Vec<BatchFolderEntry>,
}

impl BatchSortPlan {
    pub fn ready_plans(&self) -> impl Iterator<Item = &SortPlan> {
        self.entries
            .iter()
            .filter_map(|entry| entry.result.as_ref().ok())
    }

    pub fn ready_folders(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.result.is_ok())
            .count()
    }

    pub fn failed_folders(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.result.is_err())
            .count()
    }

    /// Aggregated summary across all ready folder plans.
    pub fn summary(&self) -> PlanSummary {
        let mut total = PlanSummary::default();
        for plan in self.ready_plans() {
            let summary = plan.summary();
            total.total_seen += summary.total_seen;
            total.items += summary.items;
            total.to_move += summary.to_move;
            total.skipped_scan += summary.skipped_scan;
            total.skipped_plan += summary.skipped_plan;
            total.conflicts_total += summary.conflicts_total;
            total.conflicts_pending += summary.conflicts_pending;
            total.attachments += summary.attachments;
            total.bytes += summary.bytes;
        }
        total
    }

    pub fn pending_conflicts(&self) -> usize {
        self.ready_plans().map(SortPlan::pending_conflicts).sum()
    }

    /// First pending conflict in folder order: `(folder_index, item_index)`.
    pub fn first_pending_conflict(&self) -> Option<(usize, usize)> {
        self.entries
            .iter()
            .enumerate()
            .find_map(|(folder_index, entry)| {
                let plan = entry.result.as_ref().ok()?;
                plan.items
                    .iter()
                    .position(|item| item.resolution == Resolution::Pending)
                    .map(|item_index| (folder_index, item_index))
            })
    }

    /// Resolves one pending conflict or all pending conflicts across every plan.
    pub fn resolve_conflict(
        &mut self,
        folder_index: usize,
        item_index: usize,
        choice: ConflictChoice,
        apply_to_all: bool,
    ) -> Result<(), CoreError> {
        let entry = self.entries.get_mut(folder_index).ok_or_else(|| {
            CoreError::InvalidInput(format!("batch folder index {folder_index} is out of range"))
        })?;
        let plan = entry.result.as_mut().map_err(|_| {
            CoreError::InvalidInput(format!(
                "folder {} has no sort plan",
                entry.folder.display()
            ))
        })?;
        plan.resolve_conflict(item_index, choice, apply_to_all)?;
        if apply_to_all {
            for entry in &mut self.entries {
                let Ok(plan) = &mut entry.result else {
                    continue;
                };
                if let Some(index) = plan
                    .items
                    .iter()
                    .position(|item| item.resolution == Resolution::Pending)
                {
                    plan.resolve_conflict(index, choice, true)?;
                }
            }
        }
        Ok(())
    }

    /// Items in any folder whose move would affect a PATH entry.
    pub fn path_warning_items(&self) -> Vec<(usize, &PlanItem)> {
        let mut items = Vec::new();
        for (folder_index, entry) in self.entries.iter().enumerate() {
            let Ok(plan) = &entry.result else {
                continue;
            };
            for item in plan.path_warning_items() {
                items.push((folder_index, item));
            }
        }
        items
    }

    pub fn has_pending_path_warning(&self) -> bool {
        self.ready_plans().any(SortPlan::has_pending_path_warning)
    }

    /// Applies the PATH warning decision to every plan that still has one.
    pub fn resolve_path_warning(&mut self, ignore: bool) {
        for entry in &mut self.entries {
            let Ok(plan) = &mut entry.result else {
                continue;
            };
            if plan.has_pending_path_warning() {
                plan.resolve_path_warning(ignore);
            }
        }
    }

    /// Number of plan items across folders that actually have moves.
    pub fn execution_item_total(&self) -> usize {
        self.ready_plans()
            .filter(|plan| plan.summary().to_move > 0)
            .map(|plan| plan.items.len())
            .sum()
    }
}

/// Progress of a batch analysis (folder and per-entry scan progress).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchPlanProgress {
    pub folder_index: usize,
    pub folders_total: usize,
    pub folder: PathBuf,
    pub done: usize,
    pub total: usize,
    pub current: Option<String>,
}

/// Aggregated progress of a batch execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchExecProgress {
    pub folder_index: usize,
    pub folders_total: usize,
    pub folder: PathBuf,
    /// Items processed across the whole batch.
    pub done: usize,
    /// Total items across all folders with moves.
    pub total: usize,
    pub current: Option<String>,
}

#[derive(Debug, Clone)]
pub enum BatchExecutionOutcome {
    Executed(OperationRecord),
    NothingToMove,
    PlanFailed(BatchFolderError),
    Failed(String),
    Cancelled,
}

#[derive(Debug, Clone)]
pub struct BatchFolderExecution {
    pub folder: PathBuf,
    pub outcome: BatchExecutionOutcome,
}

#[derive(Debug, Clone, Default)]
pub struct BatchExecutionReport {
    pub folders: Vec<BatchFolderExecution>,
    pub cancelled: bool,
}

impl BatchExecutionReport {
    pub fn operations(&self) -> impl Iterator<Item = &OperationRecord> {
        self.folders
            .iter()
            .filter_map(|folder| match &folder.outcome {
                BatchExecutionOutcome::Executed(operation) => Some(operation),
                _ => None,
            })
    }

    /// Number of folders that failed during planning or execution.
    pub fn folder_errors(&self) -> usize {
        self.folders
            .iter()
            .filter(|folder| {
                matches!(
                    folder.outcome,
                    BatchExecutionOutcome::PlanFailed(_) | BatchExecutionOutcome::Failed(_)
                )
            })
            .count()
    }

    pub fn executed_folders(&self) -> usize {
        self.folders
            .iter()
            .filter(|folder| matches!(folder.outcome, BatchExecutionOutcome::Executed(_)))
            .count()
    }
}

/// Builds independent plans for `folders` using their per-folder settings.
///
/// Duplicate paths are ignored. A blocked, missing or invalid folder is stored
/// as an error entry instead of aborting the whole batch; an empty list is
/// rejected.
pub fn build_batch_plan(
    folders: &[PathBuf],
    config: &AppConfig,
    guard: &PathGuard,
) -> Result<BatchSortPlan, CoreError> {
    let cancel = AtomicBool::new(false);
    build_batch_plan_with_progress(folders, config, guard, &cancel, &mut |_| {})
}

/// Builds a batch plan with cancellation checks between folders (and inside
/// every folder scan) and aggregated progress events.
///
/// Cancellation returns [`CoreError::Cancelled`] without returning a partial
/// batch plan.
pub fn build_batch_plan_with_progress(
    folders: &[PathBuf],
    config: &AppConfig,
    guard: &PathGuard,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(BatchPlanProgress),
) -> Result<BatchSortPlan, CoreError> {
    let path_entries = current_path_entries();
    build_batch_plan_with_path_entries_progress(
        folders,
        config,
        guard,
        &path_entries,
        cancel,
        progress,
    )
}

#[cfg(test)]
pub(crate) fn build_batch_plan_with_path_entries(
    folders: &[PathBuf],
    config: &AppConfig,
    guard: &PathGuard,
    path_entries: &[PathBuf],
) -> Result<BatchSortPlan, CoreError> {
    let cancel = AtomicBool::new(false);
    build_batch_plan_with_path_entries_progress(
        folders,
        config,
        guard,
        path_entries,
        &cancel,
        &mut |_| {},
    )
}

pub(crate) fn build_batch_plan_with_path_entries_progress(
    folders: &[PathBuf],
    config: &AppConfig,
    guard: &PathGuard,
    path_entries: &[PathBuf],
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(BatchPlanProgress),
) -> Result<BatchSortPlan, CoreError> {
    let mut seen = HashSet::new();
    let mut unique_folders = Vec::new();
    for raw in folders {
        if raw.as_os_str().is_empty() {
            continue;
        }
        let folder = normalize_path(raw);
        let key = path_key(&folder);
        if seen.insert(key) {
            unique_folders.push(folder);
        }
    }
    if unique_folders.is_empty() {
        return Err(CoreError::InvalidInput("no folders selected".to_owned()));
    }
    let folders_total = unique_folders.len();
    let mut entries = Vec::with_capacity(folders_total);
    for (folder_index, folder) in unique_folders.into_iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(CoreError::Cancelled);
        }
        progress(BatchPlanProgress {
            folder_index,
            folders_total,
            folder: folder.clone(),
            done: 0,
            total: 0,
            current: None,
        });
        if cancel.load(Ordering::Relaxed) {
            return Err(CoreError::Cancelled);
        }
        let result = if let Err(block) = guard.check(&folder) {
            let reason = block.reason().to_owned();
            Err(BatchFolderError::Blocked {
                path: block.path,
                reason,
            })
        } else if !folder.is_dir() {
            Err(BatchFolderError::Missing)
        } else {
            let settings = config
                .folder(&folder)
                .cloned()
                .unwrap_or_else(|| FolderSettings::new(&folder));
            let progress_folder = folder.clone();
            let mut folder_progress = |scan: ScanProgress| {
                progress(BatchPlanProgress {
                    folder_index,
                    folders_total,
                    folder: progress_folder.clone(),
                    done: scan.done,
                    total: scan.total,
                    current: scan.current,
                });
            };
            match build_plan_with_path_entries_progress(
                &folder,
                &settings,
                guard,
                path_entries,
                cancel,
                &mut folder_progress,
            ) {
                Ok(plan) => Ok(plan),
                Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
                Err(CoreError::BlockedPath { path, reason }) => {
                    Err(BatchFolderError::Blocked { path, reason })
                }
                Err(other) => Err(BatchFolderError::Failed(other.to_string())),
            }
        };
        entries.push(BatchFolderEntry { folder, result });
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(CoreError::Cancelled);
    }
    Ok(BatchSortPlan {
        id: Uuid::new_v4(),
        created_at: Local::now().to_rfc3339_opts(SecondsFormat::Millis, false),
        entries,
    })
}

/// Executes every ready folder plan sequentially, producing one journal
/// operation per folder.
///
/// Before any move the whole batch is validated: pending conflicts and PATH
/// warnings reject execution, and every folder with moves is re-checked with
/// `PathGuard` and must still be a directory. Folders with planning errors or
/// no moves are reported but skipped. Cancellation stops the remaining folders.
pub fn execute_batch_plan(
    plan: &BatchSortPlan,
    paths: &DataPaths,
    guard: &PathGuard,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(BatchExecProgress),
) -> Result<BatchExecutionReport, CoreError> {
    let pending = plan.pending_conflicts();
    if pending > 0 {
        return Err(CoreError::InvalidInput(format!(
            "batch plan has {pending} unresolved conflict(s)"
        )));
    }
    if plan.has_pending_path_warning() {
        return Err(CoreError::InvalidInput(
            "batch plan has an unresolved PATH warning".to_owned(),
        ));
    }

    let mut total_items = 0usize;
    let mut has_moves = false;
    for entry in &plan.entries {
        let Ok(folder_plan) = &entry.result else {
            continue;
        };
        if folder_plan.summary().to_move == 0 {
            continue;
        }
        has_moves = true;
        guard.check(&folder_plan.parent).map_err(|block| {
            let reason = block.reason().to_owned();
            CoreError::BlockedPath {
                path: block.path,
                reason,
            }
        })?;
        if !folder_plan.parent.is_dir() {
            return Err(CoreError::InvalidInput(format!(
                "folder not found: {}",
                folder_plan.parent.display()
            )));
        }
        total_items += folder_plan.items.len();
    }
    if !has_moves {
        return Err(CoreError::InvalidInput(
            "batch plan has nothing to move".to_owned(),
        ));
    }

    let folders_total = plan.entries.len();
    let mut report = BatchExecutionReport {
        folders: Vec::with_capacity(folders_total),
        cancelled: false,
    };
    let mut completed_before = 0usize;

    for (folder_index, entry) in plan.entries.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            for remaining in &plan.entries[folder_index..] {
                report.folders.push(BatchFolderExecution {
                    folder: remaining.folder.clone(),
                    outcome: BatchExecutionOutcome::Cancelled,
                });
            }
            break;
        }
        let folder_plan = match &entry.result {
            Ok(folder_plan) => folder_plan,
            Err(err) => {
                report.folders.push(BatchFolderExecution {
                    folder: entry.folder.clone(),
                    outcome: BatchExecutionOutcome::PlanFailed(err.clone()),
                });
                continue;
            }
        };
        if folder_plan.summary().to_move == 0 {
            report.folders.push(BatchFolderExecution {
                folder: entry.folder.clone(),
                outcome: BatchExecutionOutcome::NothingToMove,
            });
            continue;
        }

        let base_done = completed_before;
        let items = folder_plan.items.len();
        let folder = folder_plan.parent.clone();
        let operation = {
            let mut folder_progress = |event: ExecProgress| {
                progress(BatchExecProgress {
                    folder_index,
                    folders_total,
                    folder: folder.clone(),
                    done: base_done + event.done,
                    total: total_items,
                    current: event.current,
                });
            };
            execute_plan(folder_plan, paths, cancel, &mut folder_progress)
        };
        completed_before += items;
        match operation {
            Ok(operation) => {
                let was_cancelled = operation.status == OperationStatus::Cancelled
                    || cancel.load(Ordering::Relaxed);
                report.folders.push(BatchFolderExecution {
                    folder: entry.folder.clone(),
                    outcome: BatchExecutionOutcome::Executed(operation),
                });
                if was_cancelled {
                    report.cancelled = true;
                    for remaining in &plan.entries[folder_index + 1..] {
                        report.folders.push(BatchFolderExecution {
                            folder: remaining.folder.clone(),
                            outcome: BatchExecutionOutcome::Cancelled,
                        });
                    }
                    break;
                }
            }
            Err(err) => {
                report.folders.push(BatchFolderExecution {
                    folder: entry.folder.clone(),
                    outcome: BatchExecutionOutcome::Failed(err.to_string()),
                });
            }
        }
    }

    progress(BatchExecProgress {
        folder_index: folders_total.saturating_sub(1),
        folders_total,
        folder: plan
            .entries
            .last()
            .map(|entry| entry.folder.clone())
            .unwrap_or_default(),
        done: completed_before,
        total: total_items,
        current: None,
    });
    Ok(report)
}

#[cfg(test)]
mod tests {
    #![allow(deprecated)]

    use super::*;
    use crate::config::ConflictPolicy;
    use crate::journal::Journal;
    use crate::undo::undo_operation;
    use std::fs;
    use std::path::Path;
    use std::time::{Duration, UNIX_EPOCH};

    fn safe_tempdir() -> tempfile::TempDir {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp");
        fs::create_dir_all(&base).expect("create test temp base");
        let base = dunce::canonicalize(&base).expect("canonical test temp base");
        tempfile::Builder::new()
            .prefix("sorter-batch-")
            .tempdir_in(&base)
            .expect("tempdir")
    }

    fn write_file(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir parent");
        }
        fs::write(path, bytes).expect("write file");
    }

    fn set_mtime(path: &Path, unix_seconds: u64) {
        let time = UNIX_EPOCH + Duration::from_secs(unix_seconds);
        filetime::set_file_mtime(path, filetime::FileTime::from_system_time(time))
            .expect("set mtime");
    }

    struct Fixture {
        _temp: tempfile::TempDir,
        data: DataPaths,
        guard: PathGuard,
        config: AppConfig,
        one: PathBuf,
        two: PathBuf,
    }

    fn fixture() -> Fixture {
        let temp = safe_tempdir();
        let data = DataPaths::at(temp.path().join("app-data"));
        data.ensure_dirs().expect("app data dirs");
        let guard = PathGuard::new(data.root.clone());
        let one = temp.path().join("one");
        let two = temp.path().join("two");
        fs::create_dir_all(&one).expect("mkdir one");
        fs::create_dir_all(&two).expect("mkdir two");
        let mut config = AppConfig::default();
        config.ensure_folder(&one);
        config.ensure_folder(&two);
        Fixture {
            _temp: temp,
            data,
            guard,
            config,
            one,
            two,
        }
    }

    #[test]
    fn build_batch_plan_keeps_independent_plans_and_aggregates_summary() {
        let mut fx = fixture();
        // The first folder excludes *.txt; the second keeps its default settings.
        fx.config
            .ensure_folder(&fx.one)
            .exclude_globs
            .push("*.txt".to_owned());
        let one_file = fx.one.join("ignored.txt");
        let two_file = fx.two.join("kept.txt");
        write_file(&one_file, b"ignored");
        write_file(&two_file, b"kept");
        set_mtime(&one_file, 1_700_000_000);
        set_mtime(&two_file, 1_700_000_100);

        let plan = build_batch_plan(
            &[fx.one.clone(), fx.one.clone(), fx.two.clone()],
            &fx.config,
            &fx.guard,
        )
        .expect("batch plan");
        assert_eq!(plan.entries.len(), 2, "duplicate folder must be ignored");
        assert_eq!(plan.ready_folders(), 2);
        assert_eq!(plan.failed_folders(), 0);
        let first = plan.entries[0].result.as_ref().expect("first plan");
        let second = plan.entries[1].result.as_ref().expect("second plan");
        assert_eq!(first.parent, normalize_path(&fx.one));
        assert_eq!(second.parent, normalize_path(&fx.two));
        assert_eq!(first.summary().to_move, 0);
        assert_eq!(second.summary().to_move, 1);
        let summary = plan.summary();
        assert_eq!(summary.to_move, 1);
        assert_eq!(summary.skipped_scan, 1);
        assert_eq!(summary.bytes, 4);
        assert_eq!(plan.execution_item_total(), second.items.len());
    }

    #[test]
    fn batch_analysis_reports_blocked_and_missing_without_blocking_valid() {
        let fx = fixture();
        write_file(&fx.two.join("ok.txt"), b"ok");
        let missing = fx.two.parent().expect("parent").join("missing-folder");
        let blocked = fx.data.root.join("blocked-folder");
        fs::create_dir_all(&blocked).expect("mkdir blocked folder");

        let plan = build_batch_plan(
            &[fx.one.clone(), missing.clone(), blocked, fx.two.clone()],
            &fx.config,
            &fx.guard,
        )
        .expect("batch plan");
        assert_eq!(plan.entries.len(), 4);
        assert!(plan.entries[0].result.is_ok());
        assert_eq!(plan.entries[1].result, Err(BatchFolderError::Missing));
        assert!(matches!(
            plan.entries[2].result,
            Err(BatchFolderError::Blocked { .. })
        ));
        assert!(plan.entries[3].result.is_ok());
        assert_eq!(plan.ready_folders(), 2);
        assert_eq!(plan.failed_folders(), 2);
        assert_eq!(plan.summary().to_move, 1);
    }

    #[test]
    fn batch_resolves_conflicts_across_all_plans() {
        let fx = fixture();
        let one_file = fx.one.join("a.txt");
        let two_file = fx.two.join("a.txt");
        write_file(&one_file, b"new one");
        write_file(&two_file, b"new two");
        set_mtime(&one_file, 1_700_100_000);
        set_mtime(&two_file, 1_700_100_000);

        let initial = build_batch_plan(&[fx.one.clone(), fx.two.clone()], &fx.config, &fx.guard)
            .expect("initial plan");
        let target_one = initial.entries[0].result.as_ref().expect("one plan").items[0]
            .target
            .clone();
        let target_two = initial.entries[1].result.as_ref().expect("two plan").items[0]
            .target
            .clone();
        write_file(&target_one, b"old one");
        write_file(&target_two, b"old two");

        let mut plan = build_batch_plan(&[fx.one.clone(), fx.two.clone()], &fx.config, &fx.guard)
            .expect("conflict plan");
        assert_eq!(plan.pending_conflicts(), 2);
        let (folder_index, item_index) = plan.first_pending_conflict().expect("pending conflict");
        assert_eq!((folder_index, item_index), (0, 0));
        plan.resolve_conflict(folder_index, item_index, ConflictChoice::Rename, true)
            .expect("resolve all");
        assert_eq!(plan.pending_conflicts(), 0);
        for entry in &plan.entries {
            let folder_plan = entry.result.as_ref().expect("folder plan");
            let item = &folder_plan.items[0];
            assert_eq!(item.resolution, Resolution::Rename);
            let final_target = item.final_target.as_ref().expect("renamed target");
            assert_eq!(
                final_target.file_name().and_then(|n| n.to_str()),
                Some("a (1).txt")
            );
        }
    }

    #[test]
    fn batch_path_warning_blocks_execute_until_resolved() {
        let fx = fixture();
        let protected = fx.one.join("tool.exe");
        let other = fx.one.join("other.txt");
        write_file(&protected, b"tool");
        write_file(&other, b"other");
        let entries = vec![protected.clone()];
        let mut plan = build_batch_plan_with_path_entries(
            std::slice::from_ref(&fx.one),
            &fx.config,
            &fx.guard,
            &entries,
        )
        .expect("plan");
        assert!(plan.has_pending_path_warning());

        let cancel = AtomicBool::new(false);
        let err = execute_batch_plan(&plan, &fx.data, &fx.guard, &cancel, &mut |_| {})
            .expect_err("unresolved PATH warning must reject execution");
        assert!(matches!(err, CoreError::InvalidInput(_)));
        assert!(protected.exists());
        assert!(other.exists());
        assert!(Journal::new(&fx.data)
            .list_operations()
            .expect("journal")
            .is_empty());

        plan.resolve_path_warning(true);
        assert!(!plan.has_pending_path_warning());
        let report = execute_batch_plan(&plan, &fx.data, &fx.guard, &cancel, &mut |_| {})
            .expect("execute after resolve");
        assert_eq!(report.executed_folders(), 1);
        assert!(protected.exists(), "ignored PATH item must stay in place");
        assert!(!other.exists());
        assert_eq!(report.operations().count(), 1);
    }

    #[test]
    fn execute_batch_creates_separate_operations_and_undo_restores_each_folder() {
        let fx = fixture();
        let one_file = fx.one.join("one.txt");
        let two_file = fx.two.join("two.txt");
        write_file(&one_file, b"one");
        write_file(&two_file, b"two");
        set_mtime(&one_file, 1_700_200_000);
        set_mtime(&two_file, 1_700_200_100);

        let plan = build_batch_plan(&[fx.one.clone(), fx.two.clone()], &fx.config, &fx.guard)
            .expect("batch plan");
        let first_target = plan.entries[0].result.as_ref().expect("one plan").items[0]
            .target
            .clone();
        let second_target = plan.entries[1].result.as_ref().expect("two plan").items[0]
            .target
            .clone();

        let mut progress_calls = 0usize;
        let report = execute_batch_plan(
            &plan,
            &fx.data,
            &fx.guard,
            &AtomicBool::new(false),
            &mut |progress| {
                progress_calls += 1;
                assert!(progress.folders_total >= 1);
                assert!(progress.done <= progress.total);
            },
        )
        .expect("execute batch");
        assert!(progress_calls >= 3);
        assert!(!report.cancelled);
        assert_eq!(report.executed_folders(), 2);
        assert_eq!(report.folder_errors(), 0);
        let operations: Vec<OperationRecord> = report.operations().cloned().collect();
        assert_eq!(operations.len(), 2);
        assert_ne!(operations[0].id, operations[1].id);
        assert_eq!(operations[0].parent, normalize_path(&fx.one));
        assert_eq!(operations[1].parent, normalize_path(&fx.two));
        assert_eq!(
            Journal::new(&fx.data)
                .list_operations()
                .expect("journal")
                .len(),
            2
        );
        assert!(!one_file.exists());
        assert!(!two_file.exists());
        assert_eq!(fs::read(&first_target).expect("first target"), b"one");
        assert_eq!(fs::read(&second_target).expect("second target"), b"two");

        let cancel = AtomicBool::new(false);
        undo_operation(&operations[0].id, &fx.data, &cancel, &mut |_| {})
            .expect("undo first folder");
        assert_eq!(fs::read(&one_file).expect("one restored"), b"one");
        assert!(!first_target.exists());
        assert!(
            !two_file.exists(),
            "undoing the first folder must not affect the second"
        );
        undo_operation(&operations[1].id, &fx.data, &cancel, &mut |_| {})
            .expect("undo second folder");
        assert_eq!(fs::read(&two_file).expect("two restored"), b"two");
        assert!(!second_target.exists());
    }

    #[test]
    fn execute_batch_rechecks_guard_before_moving() {
        let fx = fixture();
        let one_file = fx.one.join("one.txt");
        let two_file = fx.two.join("two.txt");
        write_file(&one_file, b"one");
        write_file(&two_file, b"two");
        let plan = build_batch_plan(&[fx.one.clone(), fx.two.clone()], &fx.config, &fx.guard)
            .expect("batch plan");

        // A different guard now protects one of the folders (as app data).
        let changed_guard = PathGuard::new(fx.one.clone());
        let err = execute_batch_plan(
            &plan,
            &fx.data,
            &changed_guard,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect_err("guarded folder must reject the whole batch");
        assert!(matches!(err, CoreError::BlockedPath { .. }));
        assert!(one_file.exists());
        assert!(two_file.exists(), "preflight must reject before any move");
        assert!(Journal::new(&fx.data)
            .list_operations()
            .expect("journal")
            .is_empty());
    }

    #[test]
    fn cancel_before_execute_marks_remaining_folders_cancelled() {
        let fx = fixture();
        let one_file = fx.one.join("one.txt");
        let two_file = fx.two.join("two.txt");
        write_file(&one_file, b"one");
        write_file(&two_file, b"two");
        let plan = build_batch_plan(&[fx.one.clone(), fx.two.clone()], &fx.config, &fx.guard)
            .expect("batch plan");
        let cancel = AtomicBool::new(true);
        let report = execute_batch_plan(&plan, &fx.data, &fx.guard, &cancel, &mut |_| {})
            .expect("cancelled batch");
        assert!(report.cancelled);
        assert_eq!(report.executed_folders(), 0);
        assert_eq!(report.folders.len(), 2);
        assert!(report
            .folders
            .iter()
            .all(|folder| matches!(folder.outcome, BatchExecutionOutcome::Cancelled)));
        assert!(one_file.exists());
        assert!(two_file.exists());
        assert!(Journal::new(&fx.data)
            .list_operations()
            .expect("journal")
            .is_empty());
    }

    #[test]
    fn planning_errors_are_skipped_while_valid_folder_executes() {
        let mut fx = fixture();
        fx.config.ensure_folder(&fx.one).conflict_policy = ConflictPolicy::Rename;
        write_file(&fx.one.join("one.txt"), b"one");
        let missing = fx.one.parent().expect("parent").join("missing-folder");
        let plan = build_batch_plan(&[missing, fx.one.clone()], &fx.config, &fx.guard)
            .expect("batch plan");
        assert_eq!(plan.entries.len(), 2);
        assert_eq!(plan.failed_folders(), 1);
        let report = execute_batch_plan(
            &plan,
            &fx.data,
            &fx.guard,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect("execute valid folder");
        assert_eq!(report.executed_folders(), 1);
        assert_eq!(report.folder_errors(), 1);
        assert!(matches!(
            report.folders[0].outcome,
            BatchExecutionOutcome::PlanFailed(BatchFolderError::Missing)
        ));
        assert_eq!(report.operations().count(), 1);
    }

    #[test]
    fn empty_folder_list_is_rejected() {
        let fx = fixture();
        let err = build_batch_plan(&[], &fx.config, &fx.guard).expect_err("empty batch must fail");
        assert!(matches!(err, CoreError::InvalidInput(_)));
    }

    #[test]
    fn batch_analysis_reports_progress_and_cancels() {
        let fx = fixture();
        write_file(&fx.one.join("one.txt"), b"one");
        write_file(&fx.two.join("two.txt"), b"two");
        let cancel = AtomicBool::new(false);
        let mut events = Vec::new();
        let plan = build_batch_plan_with_progress(
            &[fx.one.clone(), fx.two.clone()],
            &fx.config,
            &fx.guard,
            &cancel,
            &mut |event| events.push(event),
        )
        .expect("batch plan");
        assert_eq!(plan.ready_folders(), 2);
        assert!(events.iter().any(|event| {
            event.folder_index == 1
                && event.folders_total == 2
                && event.current.as_deref() == Some("two.txt")
        }));
        assert!(events
            .iter()
            .any(|event| event.folder_index == 0 && event.current.as_deref() == Some("one.txt")));

        let cancel = AtomicBool::new(false);
        let result = build_batch_plan_with_progress(
            &[fx.one.clone(), fx.two.clone()],
            &fx.config,
            &fx.guard,
            &cancel,
            &mut |event| {
                if event.folder_index == 0 && event.current.is_some() {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
        );
        assert!(matches!(result, Err(CoreError::Cancelled)));
        assert!(fx.one.join("one.txt").exists());
        assert!(fx.two.join("two.txt").exists());
    }
}
