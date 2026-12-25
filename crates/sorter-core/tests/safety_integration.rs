//! End-to-end integration tests for sorting, conflicts, safety and undo (T-018).
//!
//! All file operations happen inside fresh temporary directories under
//! `target/test-tmp` and are removed automatically when each test finishes.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use sorter_core::batch::{build_batch_plan, execute_batch_plan};
use sorter_core::config::{AppConfig, ConflictPolicy, FolderSettings};
use sorter_core::error::CoreError;
use sorter_core::execute::execute_plan;
use sorter_core::journal::{ItemState, Journal, OperationKind, OperationStatus};
use sorter_core::path_guard::{PathBlockKind, PathGuard};
use sorter_core::paths::DataPaths;
use sorter_core::plan::{build_plan, ConflictChoice};
use sorter_core::undo::{undo_block_reason, undo_operation};

fn temp_workspace() -> (
    tempfile::TempDir,
    PathBuf,
    DataPaths,
    PathGuard,
    FolderSettings,
) {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp");
    fs::create_dir_all(&base).expect("create target/test-tmp");
    let base = dunce::canonicalize(&base).expect("canonicalize target/test-tmp");
    let temp = tempfile::Builder::new()
        .prefix("sorter-int-")
        .tempdir_in(base)
        .expect("create integration tempdir");
    let root = temp.path().join("Downloads");
    fs::create_dir_all(&root).expect("create temp root");
    let data = DataPaths::at(temp.path().join("app-data"));
    data.ensure_dirs().expect("create app data dirs");
    let guard = PathGuard::new(data.root.clone());
    let settings = FolderSettings::new(&root);
    (temp, root, data, guard, settings)
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, content).expect("write temp file");
}

fn read_file(path: &Path) -> String {
    fs::read_to_string(path).expect("read temp file")
}

fn target_for(plan: &sorter_core::plan::SortPlan, name: &str) -> PathBuf {
    plan.items
        .iter()
        .find(|item| item.name == name)
        .and_then(|item| {
            item.final_target
                .clone()
                .or_else(|| Some(item.target.clone()))
        })
        .unwrap_or_else(|| panic!("plan item not found: {name}"))
}

#[test]
fn full_cycle_in_temp_sorts_and_undoes_files_and_folders() {
    let (_temp, root, data, guard, mut settings) = temp_workspace();
    settings.conflict_policy = ConflictPolicy::Rename;
    write_file(&root.join("report.txt"), "report body");
    write_file(&root.join("Project").join("inside.txt"), "nested body");

    let plan = build_plan(&root, &settings, &guard).expect("build plan");
    assert_eq!(plan.summary().to_move, 2);
    assert!(!plan.has_pending_path_warning());
    let report_target = target_for(&plan, "report.txt");
    let project_target = target_for(&plan, "Project");
    assert!(report_target.ends_with("report.txt"));
    assert!(project_target.ends_with("Project"));

    let cancel = AtomicBool::new(false);
    let mut progress_calls = 0usize;
    let operation =
        execute_plan(&plan, &data, &cancel, &mut |_| progress_calls += 1).expect("execute plan");
    assert!(progress_calls >= 2);
    assert_eq!(operation.kind, OperationKind::Sort);
    assert_eq!(operation.status, OperationStatus::Completed);
    assert_eq!(operation.items.len(), 2);
    assert!(operation
        .items
        .iter()
        .all(|item| item.state == ItemState::Moved));
    assert!(!root.join("report.txt").exists());
    assert!(!root.join("Project").exists());
    assert_eq!(read_file(&report_target), "report body");
    assert_eq!(read_file(&project_target.join("inside.txt")), "nested body");

    let journal = Journal::new(&data);
    let loaded = journal
        .load_operation(&operation.id)
        .expect("operation in journal");
    assert_eq!(loaded.items.len(), 2);
    assert!(undo_block_reason(&loaded).is_none());

    let undone =
        undo_operation(&operation.id, &data, &cancel, &mut |_| {}).expect("undo operation");
    assert_eq!(undone.kind, OperationKind::Undo);
    assert_eq!(undone.status, OperationStatus::Completed);
    assert!(undone
        .items
        .iter()
        .all(|item| item.state == ItemState::Moved));
    assert_eq!(read_file(&root.join("report.txt")), "report body");
    assert_eq!(
        read_file(&root.join("Project").join("inside.txt")),
        "nested body"
    );
    assert!(!report_target.exists());
    assert!(!project_target.exists());

    let original = journal
        .load_operation(&operation.id)
        .expect("original operation after undo");
    assert!(original
        .items
        .iter()
        .all(|item| item.state == ItemState::Undone));
    assert_eq!(
        undo_block_reason(&original),
        Some(sorter_core::undo::UndoBlockReason::NothingToUndo)
    );
}

#[test]
fn pending_ask_conflict_blocks_execute_until_renamed() {
    let (_temp, root, data, guard, mut settings) = temp_workspace();
    settings.conflict_policy = ConflictPolicy::Ask;
    write_file(&root.join("same.txt"), "new");

    let initial = build_plan(&root, &settings, &guard).expect("initial plan");
    let target = target_for(&initial, "same.txt");
    write_file(&target, "old");

    let mut plan = build_plan(&root, &settings, &guard).expect("plan with conflict");
    assert_eq!(plan.pending_conflicts(), 1);
    let cancel = AtomicBool::new(false);
    let error = execute_plan(&plan, &data, &cancel, &mut |_| {})
        .expect_err("unresolved ask conflict must block execution");
    assert!(matches!(error, CoreError::InvalidInput(_)));
    assert_eq!(read_file(&root.join("same.txt")), "new");
    assert_eq!(read_file(&target), "old");

    let pending_index = plan
        .items
        .iter()
        .position(|item| item.resolution == sorter_core::plan::Resolution::Pending)
        .expect("pending item");
    plan.resolve_conflict(pending_index, ConflictChoice::Rename, false)
        .expect("resolve conflict as rename");
    assert_eq!(plan.pending_conflicts(), 0);
    let renamed = target_for(&plan, "same.txt");
    assert_ne!(renamed, target);
    assert!(renamed
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("same (") && name.ends_with(").txt")));

    let operation =
        execute_plan(&plan, &data, &cancel, &mut |_| {}).expect("execute resolved plan");
    assert_eq!(operation.status, OperationStatus::Completed);
    assert_eq!(read_file(&target), "old");
    assert_eq!(read_file(&renamed), "new");
    assert!(!root.join("same.txt").exists());
}

#[test]
fn overwrite_policy_preserves_existing_target_in_backups() {
    let (_temp, root, data, guard, mut settings) = temp_workspace();
    write_file(&root.join("same.txt"), "new");
    let initial = build_plan(&root, &settings, &guard).expect("initial plan");
    let target = target_for(&initial, "same.txt");
    write_file(&target, "old");

    settings.conflict_policy = ConflictPolicy::Overwrite;
    let plan = build_plan(&root, &settings, &guard).expect("overwrite plan");
    let operation = execute_plan(&plan, &data, &AtomicBool::new(false), &mut |_| {})
        .expect("execute overwrite");
    assert_eq!(read_file(&target), "new");

    let item = operation
        .items
        .iter()
        .find(|item| item.target == target)
        .expect("overwritten item");
    let backup = item.backup.as_ref().expect("backup record");
    assert!(backup.path.starts_with(data.backups_dir()));
    assert!(backup.path.exists());
    assert_eq!(read_file(&backup.path), "old");
}

#[test]
fn undo_does_not_overwrite_a_file_modified_after_move() {
    let (_temp, root, data, guard, mut settings) = temp_workspace();
    settings.conflict_policy = ConflictPolicy::Rename;
    write_file(&root.join("report.txt"), "original");
    let plan = build_plan(&root, &settings, &guard).expect("plan");
    let target = target_for(&plan, "report.txt");
    let operation =
        execute_plan(&plan, &data, &AtomicBool::new(false), &mut |_| {}).expect("execute");

    write_file(&target, "changed after sorting");
    let undone = undo_operation(&operation.id, &data, &AtomicBool::new(false), &mut |_| {})
        .expect("undo returns operation record");
    assert_eq!(undone.status, OperationStatus::Failed);
    let failed = undone
        .items
        .iter()
        .find(|item| item.state == ItemState::Failed)
        .expect("modified item skipped");
    assert_eq!(failed.error.as_deref(), Some("modified_after_move"));
    assert!(!root.join("report.txt").exists());
    assert_eq!(read_file(&target), "changed after sorting");
}

#[test]
fn path_guard_blocks_system_and_app_data_directories() {
    let (_temp, _root, data, guard, _settings) = temp_workspace();
    assert_eq!(
        guard
            .check(&data.root)
            .expect_err("app data dir must be blocked")
            .kind,
        PathBlockKind::AppDataDir
    );

    #[cfg(windows)]
    {
        let windows = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned());
        assert_eq!(
            guard
                .check(Path::new(&windows))
                .expect_err("Windows dir must be blocked")
                .kind,
            PathBlockKind::WindowsDir
        );
        let program_files =
            std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".to_owned());
        assert_eq!(
            guard
                .check(Path::new(&program_files))
                .expect_err("Program Files must always be blocked")
                .kind,
            PathBlockKind::ProgramFiles
        );
    }

    #[cfg(not(windows))]
    {
        assert!(guard.check(Path::new("/etc")).is_err());
    }
}

#[test]
fn batch_sort_in_temp_creates_separate_journal_entries_and_undoes_each_folder() {
    let (temp, root, data, guard, _settings) = temp_workspace();
    let second = temp.path().join("Downloads2");
    write_file(&root.join("first.txt"), "first body");
    write_file(&second.join("second.txt"), "second body");

    let mut config = AppConfig::default();
    config.ensure_folder(&root).conflict_policy = ConflictPolicy::Rename;
    config.ensure_folder(&second).conflict_policy = ConflictPolicy::Rename;
    let batch = build_batch_plan(&[root.clone(), second.clone()], &config, &guard)
        .expect("build batch plan");
    assert_eq!(batch.ready_folders(), 2);
    assert_eq!(batch.summary().to_move, 2);
    assert_eq!(batch.pending_conflicts(), 0);
    assert!(!batch.has_pending_path_warning());

    let report = execute_batch_plan(&batch, &data, &guard, &AtomicBool::new(false), &mut |_| {})
        .expect("execute batch");
    assert_eq!(report.executed_folders(), 2);
    assert!(!report.cancelled);
    let operations: Vec<_> = report.operations().cloned().collect();
    assert_eq!(operations.len(), 2);
    assert_ne!(operations[0].id, operations[1].id);
    assert_eq!(
        operations[0].parent,
        sorter_core::paths::normalize_path(&root)
    );
    assert_eq!(
        operations[1].parent,
        sorter_core::paths::normalize_path(&second)
    );
    assert_eq!(
        Journal::new(&data)
            .list_operations()
            .expect("journal list")
            .len(),
        2
    );
    assert!(!root.join("first.txt").exists());
    assert!(!second.join("second.txt").exists());

    undo_operation(
        &operations[0].id,
        &data,
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .expect("undo first folder");
    assert_eq!(read_file(&root.join("first.txt")), "first body");
    assert!(
        !second.join("second.txt").exists(),
        "undo of one folder must be independent from the other folder"
    );
    undo_operation(
        &operations[1].id,
        &data,
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .expect("undo second folder");
    assert_eq!(read_file(&second.join("second.txt")), "second body");
}

#[test]
fn undo_rename_policy_restores_into_free_name_and_verifies_same_volume_hash() {
    let (_temp, root, data, guard, mut settings) = temp_workspace();
    settings.conflict_policy = ConflictPolicy::Rename;
    write_file(&root.join("report.txt"), "original");
    let plan = build_plan(&root, &settings, &guard).expect("plan");
    let target = target_for(&plan, "report.txt");
    let operation =
        execute_plan(&plan, &data, &AtomicBool::new(false), &mut |_| {}).expect("execute");
    assert!(
        operation.items[0].sha256.is_some(),
        "same-volume move stores SHA-256"
    );

    write_file(&root.join("report.txt"), "occupied source");
    let undone = undo_operation(&operation.id, &data, &AtomicBool::new(false), &mut |_| {})
        .expect("undo with rename policy");
    assert_eq!(undone.status, OperationStatus::Completed);
    assert_eq!(read_file(&root.join("report.txt")), "occupied source");
    assert_eq!(read_file(&root.join("report (1).txt")), "original");
    assert!(!target.exists());
}
