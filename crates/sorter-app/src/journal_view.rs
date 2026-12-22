//! Pure formatting helpers for the Journal tab (testable without a GUI).

use std::path::PathBuf;

use sorter_core::journal::{ItemState, OperationKind, OperationRecord, OperationStatus};
use sorter_core::undo::{program_files_operations, UndoBlockReason};

use crate::i18n::{Language, Strings};

/// Formats an RFC 3339 local timestamp (`YYYY-MM-DDTHH:MM:SS…`) for display.
pub fn format_timestamp(raw: &str, language: Language) -> String {
    let bytes = raw.as_bytes();
    if bytes.len() >= 16 && bytes.get(10) == Some(&b'T') {
        let (date, time) = (&raw[..10], &raw[11..16]);
        let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        let mut parts = date.split('-');
        if let (Some(year), Some(month), Some(day), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        {
            if year.len() == 4
                && month.len() == 2
                && day.len() == 2
                && digits(year)
                && digits(month)
                && digits(day)
                && time.len() == 5
                && time.as_bytes()[2] == b':'
                && digits(&time[..2])
                && digits(&time[3..])
            {
                return match language {
                    Language::Ru => format!("{day}.{month}.{year} {time}"),
                    Language::En => format!("{year}-{month}-{day} {time}"),
                };
            }
        }
    }
    raw.to_owned()
}

pub fn kind_label(s: &Strings, kind: OperationKind) -> String {
    match kind {
        OperationKind::Sort => s.text("journal_kind_sort"),
        OperationKind::Undo => s.text("journal_kind_undo"),
    }
}

pub fn status_label(s: &Strings, op: &OperationRecord) -> String {
    let key = match (op.kind, op.status) {
        (OperationKind::Sort, OperationStatus::Running) => "journal_status_running",
        (OperationKind::Sort, OperationStatus::Completed) => "journal_status_completed",
        (OperationKind::Sort, OperationStatus::Partial) => "journal_status_partial",
        (OperationKind::Sort, OperationStatus::Failed) => "journal_status_failed",
        (OperationKind::Sort, OperationStatus::Cancelled) => "journal_status_cancelled",
        (OperationKind::Sort, OperationStatus::Interrupted) => "journal_status_interrupted",
        (OperationKind::Sort, OperationStatus::Undone) => "journal_status_undone",
        (OperationKind::Sort, OperationStatus::UndoPartial) => "journal_status_undo_partial",
        (OperationKind::Undo, OperationStatus::Running) => "journal_undo_status_running",
        (OperationKind::Undo, OperationStatus::Completed) => "journal_undo_status_completed",
        (OperationKind::Undo, OperationStatus::Failed) => "journal_undo_status_failed",
        (OperationKind::Undo, OperationStatus::Cancelled) => "journal_undo_status_cancelled",
        (OperationKind::Undo, _) => "journal_undo_status_partial",
    };
    s.text(key)
}

/// e.g. "Sort · completed" or "Undo · partially completed".
pub fn operation_title(s: &Strings, op: &OperationRecord) -> String {
    format!("{} · {}", kind_label(s, op.kind), status_label(s, op))
}

/// 1 = success, 2 = warning/neutral, 3 = error, 0 = muted.
pub fn operation_tone(op: &OperationRecord) -> i32 {
    match op.status {
        OperationStatus::Completed => 1,
        OperationStatus::Partial
        | OperationStatus::Cancelled
        | OperationStatus::Interrupted
        | OperationStatus::UndoPartial => 2,
        OperationStatus::Failed => 3,
        OperationStatus::Running | OperationStatus::Undone => 0,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OperationCounts {
    /// Items moved by a sort, or restored by an undo.
    pub moved: usize,
    /// Sort items restored back to their source by a (partial) undo.
    pub undone: usize,
    /// Items that were never moved or were deliberately skipped.
    pub skipped: usize,
    pub failed: usize,
}

pub fn operation_counts(op: &OperationRecord) -> OperationCounts {
    let mut counts = OperationCounts::default();
    for item in &op.items {
        let item_failed = item.state == ItemState::Failed
            || item
                .attachments
                .iter()
                .any(|a| a.state == ItemState::Failed);
        if item_failed {
            counts.failed += 1;
        }
        if item.state == ItemState::Moved {
            counts.moved += 1;
        } else if item.state == ItemState::Undone {
            counts.undone += 1;
        } else if !item_failed {
            counts.skipped += 1;
        }
    }
    counts
}

pub fn operation_counts_text(s: &Strings, op: &OperationRecord) -> String {
    let counts = operation_counts(op);
    match op.kind {
        OperationKind::Sort if counts.undone > 0 => s.format(
            "journal_counts_sort_undone",
            &[
                ("moved", &counts.moved.to_string()),
                ("undone", &counts.undone.to_string()),
                ("skipped", &counts.skipped.to_string()),
                ("failed", &counts.failed.to_string()),
            ],
        ),
        OperationKind::Sort => s.format(
            "journal_counts_sort",
            &[
                ("moved", &counts.moved.to_string()),
                ("skipped", &counts.skipped.to_string()),
                ("failed", &counts.failed.to_string()),
            ],
        ),
        OperationKind::Undo => s.format(
            "journal_counts_undo",
            &[
                ("restored", &counts.moved.to_string()),
                ("failed", &counts.failed.to_string()),
                ("skipped", &counts.skipped.to_string()),
            ],
        ),
    }
}

pub fn item_status(s: &Strings, op_kind: OperationKind, state: ItemState) -> (String, i32) {
    let (key, tone) = match (op_kind, state) {
        (OperationKind::Undo, ItemState::Moved) => ("item_status_restored", 1),
        (_, ItemState::Moved) => ("item_status_moved", 1),
        (_, ItemState::Undone) => ("item_status_undone", 1),
        (_, ItemState::Failed) => ("item_status_failed", 3),
        (_, ItemState::Moving) => ("item_status_moving", 2),
        (_, ItemState::Skipped) => ("item_status_skipped", 0),
        (_, ItemState::Cancelled) => ("item_status_cancelled", 0),
        (_, ItemState::Planned) => ("item_status_planned", 0),
    };
    (s.text(key), tone)
}

/// Translates journal error/skip codes into user-facing reasons.
pub fn reason_label(s: &Strings, code: &str) -> String {
    let code = code.trim();
    if let Some(rest) = code.strip_prefix("backup_restore_failed:") {
        return s.format("reason_backup_restore_failed", &[("msg", rest.trim())]);
    }
    if code.starts_with("uncertain") {
        return s.text("reason_uncertain");
    }
    if code.starts_with("lost") {
        return s.text("reason_lost");
    }
    let key = match code {
        "already_sorted" => "skip_already_sorted",
        "conflict_skipped" => "skip_conflict_skipped",
        "rename_exhausted" => "skip_rename_exhausted",
        "hidden" => "skip_hidden",
        "system" => "skip_system",
        "symlink" => "skip_symlink",
        "excluded_by_filter" => "skip_excluded",
        "temp_without_primary" => "skip_temp_without_primary",
        "primary_skipped" => "skip_primary_skipped",
        "subfolders_disabled" => "skip_subfolders_disabled",
        "date_folder" => "skip_date_folder",
        "unreadable" => "reason_unreadable",
        "target_missing" => "reason_target_missing",
        "source_exists" => "reason_source_exists",
        "type_changed" => "reason_type_changed",
        "modified_after_move" => "reason_modified_after_move",
        "backup_missing" => "reason_backup_missing",
        "attachment_undo_failed" => "reason_attachment_undo_failed",
        "cancelled" => "reason_cancelled",
        "skipped" => "reason_skipped",
        "path_protected" => "skip_path_protected",
        _ => return code.to_owned(),
    };
    s.text(key)
}

pub fn undo_block_label(s: &Strings, reason: UndoBlockReason) -> String {
    s.text(match reason {
        UndoBlockReason::NotSortOperation => "undo_block_not_sort",
        UndoBlockReason::StillRunning => "undo_block_running",
        UndoBlockReason::NothingToUndo => "undo_block_nothing",
    })
}

/// Warning about files that may have been moved out of folders listed in `PATH`.
///
/// Combines two signals: restorable legacy sort operations inside Program Files
/// (from older Sorter versions) and missing directories referenced by `PATH`
/// (any location). Returns `(text, banner_kind)`: kind 3 when there are legacy
/// operations to undo, kind 2 when only PATH entries are missing.
pub fn legacy_and_path_notice(
    language: Language,
    operations: &[OperationRecord],
    missing_paths: &[PathBuf],
) -> Option<(String, i32)> {
    let s = Strings::load(language);
    let mut parts: Vec<String> = Vec::new();
    let legacy = program_files_operations(operations);
    if !legacy.is_empty() {
        parts.push(s.format(
            "legacy_program_files_ops",
            &[("n", &legacy.len().to_string())],
        ));
    }
    if !missing_paths.is_empty() {
        const MAX_SHOWN: usize = 3;
        let mut listed: Vec<String> = missing_paths
            .iter()
            .take(MAX_SHOWN)
            .map(|path| path.display().to_string())
            .collect();
        if missing_paths.len() > MAX_SHOWN {
            listed.push("…".to_owned());
        }
        parts.push(s.format("legacy_path_missing", &[("paths", &listed.join("; "))]));
    }
    if parts.is_empty() {
        return None;
    }
    let kind = if legacy.is_empty() { 2 } else { 3 };
    Some((parts.join(" "), kind))
}

/// Localized summary of a finished undo operation: `(text, banner_kind)`.
pub fn format_undo_result(language: Language, undo_op: &OperationRecord) -> (String, i32) {
    let s = Strings::load(language);
    let counts = operation_counts(undo_op);
    let restored = counts.moved.to_string();
    let skipped = counts.skipped.to_string();
    let failed = counts.failed.to_string();
    let args = [
        ("restored", restored.as_str()),
        ("skipped", skipped.as_str()),
        ("failed", failed.as_str()),
    ];
    match undo_op.status {
        OperationStatus::Completed => (s.format("undo_result_done", &args), 1),
        OperationStatus::Cancelled => (s.format("undo_result_cancelled", &args), 2),
        OperationStatus::Partial => (s.format("undo_result_partial", &args), 2),
        _ => (s.format("undo_result_failed", &args), 3),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sorter_core::journal::{JournalItem, OperationRecord};
    use sorter_core::scan::EntryKind;
    use std::path::PathBuf;

    fn item(n: usize, state: ItemState, error: Option<&str>) -> JournalItem {
        JournalItem {
            n,
            source: PathBuf::from(format!("D:/Downloads/f{n}.txt")),
            target: PathBuf::from(format!("D:/Downloads/2020/09/13/Folder/f{n}.txt")),
            kind: EntryKind::File,
            size: 1,
            mtime_ns: None,
            state,
            error: error.map(str::to_owned),
            backup: None,
            sha256: None,
            attachments: Vec::new(),
        }
    }

    fn op(
        kind: OperationKind,
        status: OperationStatus,
        items: Vec<JournalItem>,
    ) -> OperationRecord {
        let mut op = OperationRecord::new(
            "20261222-120000-abcd".to_owned(),
            kind,
            None,
            PathBuf::from("D:/Downloads"),
            sorter_core::config::ConflictPolicy::Ask,
            items,
        );
        op.status = status;
        op
    }

    #[test]
    fn timestamp_is_localized_and_validated() {
        let raw = "2026-12-22T05:38:15.978+03:00";
        assert_eq!(format_timestamp(raw, Language::Ru), "22.12.2026 05:38");
        assert_eq!(format_timestamp(raw, Language::En), "2026-12-22 05:38");
        assert_eq!(
            format_timestamp("not a timestamp", Language::En),
            "not a timestamp"
        );
        assert_eq!(format_timestamp("2026-12-22", Language::Ru), "2026-12-22");
    }

    #[test]
    fn sort_operation_counts_moved_skipped_failed() {
        let s = Strings::load(Language::En);
        let operation = op(
            OperationKind::Sort,
            OperationStatus::Partial,
            vec![
                item(1, ItemState::Moved, None),
                item(2, ItemState::Skipped, Some("already_sorted")),
                item(3, ItemState::Failed, Some("access denied")),
                item(4, ItemState::Cancelled, None),
            ],
        );
        let counts = operation_counts(&operation);
        assert_eq!((counts.moved, counts.skipped, counts.failed), (1, 2, 1));
        let text = operation_counts_text(&s, &operation);
        assert!(text.contains("moved 1"));
        assert!(text.contains("skipped 2"));
        assert!(text.contains("errors 1"));
        assert_eq!(operation_title(&s, &operation), "Sort · partial");
        assert_eq!(operation_tone(&operation), 2);
    }

    #[test]
    fn partially_undone_sort_shows_undone_count() {
        let s = Strings::load(Language::En);
        let operation = op(
            OperationKind::Sort,
            OperationStatus::UndoPartial,
            vec![
                item(1, ItemState::Moved, None),
                item(2, ItemState::Undone, None),
            ],
        );
        let counts = operation_counts(&operation);
        assert_eq!((counts.moved, counts.undone, counts.skipped), (1, 1, 0));
        assert_eq!(
            operation_counts_text(&s, &operation),
            "moved 1 · undone 1 · skipped 0 · errors 0"
        );
        let ru = Strings::load(Language::Ru);
        assert!(operation_counts_text(&ru, &operation).contains("возвращено 1"));
    }

    #[test]
    fn attachment_failure_counts_as_error() {
        let mut moved = item(1, ItemState::Moved, None);
        moved
            .attachments
            .push(sorter_core::journal::AttachmentRecord {
                source: PathBuf::from("D:/Downloads/~$f1.txt"),
                target: PathBuf::from("D:/Downloads/2020/09/13/Folder/~$f1.txt"),
                size: 1,
                mtime_ns: None,
                state: ItemState::Failed,
                error: Some("access denied".to_owned()),
                backup: None,
                sha256: None,
            });
        let operation = op(OperationKind::Sort, OperationStatus::Partial, vec![moved]);
        let counts = operation_counts(&operation);
        assert_eq!((counts.moved, counts.skipped, counts.failed), (1, 0, 1));
    }

    #[test]
    fn undo_operation_uses_restored_wording() {
        let s = Strings::load(Language::En);
        let mut undo = op(
            OperationKind::Undo,
            OperationStatus::Failed,
            vec![
                item(1, ItemState::Failed, Some("modified_after_move")),
                item(2, ItemState::Skipped, None),
            ],
        );
        undo.undo_of = Some("20261222-110000-aaaa".to_owned());
        assert_eq!(
            undo_block_label(&s, UndoBlockReason::NotSortOperation),
            "Only sort operations can be undone."
        );
        let text = operation_counts_text(&s, &undo);
        assert!(text.contains("restored 0"));
        assert!(text.contains("not restored 1"));
        assert!(text.contains("skipped 1"));
        assert_eq!(
            item_status(&s, OperationKind::Undo, ItemState::Moved).0,
            "restored"
        );
        assert_eq!(item_status(&s, OperationKind::Undo, ItemState::Failed).1, 3);
        assert_eq!(status_label(&s, &undo), "failed");
        let (result, kind) = format_undo_result(Language::En, &undo);
        assert_eq!(kind, 3);
        assert!(result.contains("Undo failed"));
        assert!(result.contains("failed 1"));
    }

    #[test]
    fn reason_codes_are_localized() {
        let s = Strings::load(Language::Ru);
        assert_eq!(
            reason_label(&s, "modified_after_move"),
            "файл изменён после перемещения"
        );
        assert_eq!(reason_label(&s, "target_missing"), "цель отсутствует");
        assert_eq!(reason_label(&s, "source_exists"), "источник уже занят");
        assert_eq!(
            reason_label(&s, "backup_missing"),
            "резервная копия не найдена"
        );
        assert_eq!(reason_label(&s, "already_sorted"), "уже отсортировано");
        assert_eq!(reason_label(&s, "path_protected"), "путь из PATH");
        assert!(reason_label(&s, "backup_restore_failed: disk full").contains("disk full"));
        assert_eq!(reason_label(&s, "custom os error"), "custom os error");
    }

    #[test]
    fn missing_path_notice_covers_any_location_and_is_truncated() {
        let paths = vec![
            PathBuf::from(r"D:\Tools\missing-bin"),
            PathBuf::from(r"C:\Program Files\Missing2"),
            PathBuf::from(r"C:\Users\demo\gone"),
            PathBuf::from(r"E:\fourth"),
            PathBuf::from(r"E:\fifth"),
        ];
        let (text, kind) = legacy_and_path_notice(Language::Ru, &[], &paths).expect("notice");
        assert_eq!(kind, 2);
        assert!(text.contains("PATH"));
        assert!(text.contains(r"D:\Tools\missing-bin"));
        assert!(text.contains(r"C:\Program Files\Missing2"));
        assert!(text.contains('…'));
        assert!(!text.contains("fourth"));
        assert!(!text.contains("Program Files: 1"));
        assert!(legacy_and_path_notice(Language::En, &[], &[]).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn restorable_program_files_operations_raise_error_notice() {
        let mut moved = item(1, ItemState::Moved, None);
        moved.source = PathBuf::from(r"C:\Program Files\Vendor\app.exe");
        moved.target = PathBuf::from(r"C:\Program Files\Vendor\2026\01\01\Programs\app.exe");
        let mut operation = op(OperationKind::Sort, OperationStatus::Completed, vec![moved]);
        operation.parent = PathBuf::from(r"C:\Program Files\Vendor");
        let (text, kind) =
            legacy_and_path_notice(Language::En, &[operation.clone()], &[]).expect("legacy notice");
        assert_eq!(kind, 3);
        assert!(text.contains("Found previous Sorter operations in Program Files: 1"));
        assert!(text.contains("Journal"));

        // A fully restored operation no longer needs attention.
        let mut undone = operation.clone();
        undone.status = OperationStatus::Undone;
        undone.items[0].state = ItemState::Undone;
        assert!(legacy_and_path_notice(Language::En, &[undone], &[]).is_none());
    }

    #[test]
    fn timestamp_ok_for_undo_result_and_tone() {
        let operation = op(OperationKind::Sort, OperationStatus::Undone, vec![]);
        assert_eq!(operation_tone(&operation), 0);
        let undo = op(OperationKind::Sort, OperationStatus::Completed, vec![]);
        assert_eq!(operation_tone(&undo), 1);
        let (text, kind) = format_undo_result(Language::Ru, &undo);
        assert_eq!(kind, 1);
        assert!(text.starts_with("Откат завершён"));
    }
}
