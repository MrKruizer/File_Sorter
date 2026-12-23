//! Pure helpers for the Duplicates mode of the Search tab (T-015):
//! report wording, table rows, selection mapping and report export.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Local};
use slint::SharedString;
use sorter_core::search::duplicates::DuplicateReport;

use crate::controller::format_size;
use crate::i18n::Strings;
use crate::DuplicateRow;

/// Notification after a duplicate search pass; the tone matches the UI banner
/// convention (1 = success, 2 = warning/cancelled, 3 = error).
pub fn format_duplicate_report(s: &Strings, report: &DuplicateReport) -> (String, i32) {
    let groups = report.groups.len().to_string();
    let files = report.duplicate_files().to_string();
    let size = format_size(report.wasted_bytes());
    if report.cancelled {
        return (
            s.format(
                "dup_report_cancelled",
                &[
                    ("hashed", &report.hashed_files.to_string()),
                    ("candidates", &report.candidate_files.to_string()),
                ],
            ),
            2,
        );
    }
    if report.groups.is_empty() {
        return if report.errors > 0 {
            (
                s.format(
                    "dup_report_none_errors",
                    &[("errors", &report.errors.to_string())],
                ),
                2,
            )
        } else {
            (s.text("dup_report_none"), 1)
        };
    }
    if report.errors > 0 {
        (
            s.format(
                "dup_report_done_errors",
                &[
                    ("errors", &report.errors.to_string()),
                    ("groups", &groups),
                    ("files", &files),
                    ("size", &size),
                ],
            ),
            2,
        )
    } else {
        (
            s.format(
                "dup_report_done",
                &[("groups", &groups), ("files", &files), ("size", &size)],
            ),
            1,
        )
    }
}

/// Persistent summary shown under the duplicate groups title.
pub fn format_duplicate_summary(s: &Strings, report: &DuplicateReport) -> String {
    s.format(
        "dup_summary",
        &[
            ("files", &report.duplicate_files().to_string()),
            ("size", &format_size(report.wasted_bytes())),
        ],
    )
}

/// Builds the flattened table model: one group header row followed by one row
/// per duplicate file. Returns the visible rows (up to `limit`) and total rows.
pub fn build_duplicate_rows(
    report: &DuplicateReport,
    s: &Strings,
    limit: usize,
) -> (Vec<DuplicateRow>, usize) {
    let mut rows = Vec::new();
    let mut total = 0usize;
    for (index, group) in report.groups.iter().enumerate() {
        total += 1;
        if rows.len() < limit {
            rows.push(DuplicateRow {
                name: SharedString::from(s.format(
                    "dup_group_title",
                    &[
                        ("n", &(index + 1).to_string()),
                        ("size", &format_size(group.size)),
                        ("count", &group.files.len().to_string()),
                    ],
                )),
                path: SharedString::from(s.format("dup_group_hash", &[("hash", &group.hash)])),
                size: SharedString::default(),
                header: true,
            });
        }
        for file in &group.files {
            total += 1;
            if rows.len() >= limit {
                continue;
            }
            let name = file
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| file.to_string_lossy().into_owned());
            let rel = file
                .strip_prefix(&report.root)
                .unwrap_or(file)
                .to_string_lossy()
                .replace('\\', "/");
            rows.push(DuplicateRow {
                name: SharedString::from(name),
                path: SharedString::from(rel),
                size: SharedString::from(format_size(group.size)),
                header: false,
            });
        }
    }
    (rows, total)
}

/// Maps a flattened duplicate table row to a file path; group header rows
/// return `None` and cannot be selected.
pub fn duplicate_file_at(report: &DuplicateReport, row_index: usize) -> Option<PathBuf> {
    let mut row = 0usize;
    for group in &report.groups {
        if row == row_index {
            return None;
        }
        row += 1;
        for file in &group.files {
            if row == row_index {
                return Some(file.clone());
            }
            row += 1;
        }
    }
    None
}

/// Index of the selected duplicate file among the first `limit` table rows.
pub fn duplicate_selected_index(
    report: &DuplicateReport,
    selected: Option<&Path>,
    limit: usize,
) -> Option<usize> {
    let selected = selected?;
    let mut row = 0usize;
    for group in &report.groups {
        if row >= limit {
            break;
        }
        row += 1;
        for file in &group.files {
            if row >= limit {
                return None;
            }
            if file == selected {
                return Some(row);
            }
            row += 1;
        }
    }
    None
}

/// Writes `content` into `dir` as a new report file without overwriting
/// anything: if the name is already taken, `-2`, `-3`, … is appended.
pub fn write_report_file(
    dir: &Path,
    extension: &str,
    content: &str,
    now: DateTime<Local>,
) -> Result<PathBuf, String> {
    let base = format!("sorter-duplicates-{}", now.format("%Y%m%d-%H%M%S"));
    for attempt in 1..=1000u32 {
        let name = if attempt == 1 {
            format!("{base}.{extension}")
        } else {
            format!("{base}-{attempt}.{extension}")
        };
        let path = dir.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                let write_result = file
                    .write_all(content.as_bytes())
                    .and_then(|_| file.sync_all());
                if let Err(err) = write_result {
                    drop(file);
                    // Only the empty/new file created above is removed here.
                    let _ = fs::remove_file(&path);
                    return Err(err.to_string());
                }
                return Ok(path);
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.to_string()),
        }
    }
    Err("could not choose a unique report file name".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Language;
    use chrono::TimeZone;
    use sorter_core::search::duplicates::DuplicateGroup;

    fn sample_report() -> DuplicateReport {
        DuplicateReport {
            root: PathBuf::from("D:/Downloads"),
            scanned_files: 5,
            candidate_files: 4,
            hashed_files: 4,
            empty_files: 1,
            errors: 0,
            cancelled: false,
            groups: vec![
                DuplicateGroup {
                    size: 2048,
                    hash: "a".repeat(64),
                    files: vec![
                        PathBuf::from("D:/Downloads/a.bin"),
                        PathBuf::from("D:/Downloads/sub/b.bin"),
                    ],
                },
                DuplicateGroup {
                    size: 10,
                    hash: "b".repeat(64),
                    files: vec![
                        PathBuf::from("D:/Downloads/one.txt"),
                        PathBuf::from("D:/Downloads/two.txt"),
                        PathBuf::from("D:/Downloads/sub/three.txt"),
                    ],
                },
            ],
        }
    }

    #[test]
    fn report_messages_cover_success_errors_none_and_cancel() {
        let ru = Strings::load(Language::Ru);
        let en = Strings::load(Language::En);
        let mut report = sample_report();
        let (text, tone) = format_duplicate_report(&ru, &report);
        assert_eq!(tone, 1);
        assert!(text.contains("групп 2"), "{text}");
        assert!(text.contains("файлов-дубликатов 5"), "{text}");
        let (en_text, en_tone) = format_duplicate_report(&en, &report);
        assert_eq!(en_tone, 1);
        assert!(en_text.contains("groups 2"), "{en_text}");
        let summary = format_duplicate_summary(&ru, &report);
        assert!(summary.contains("5"), "{summary}");
        assert!(summary.contains("2.0 KB"), "{summary}");

        report.errors = 1;
        let (text, tone) = format_duplicate_report(&ru, &report);
        assert_eq!(tone, 2);
        assert!(text.contains("ошибками чтения (1)"), "{text}");

        report.groups.clear();
        let (text, tone) = format_duplicate_report(&en, &report);
        assert_eq!(tone, 2);
        assert!(text.contains("No duplicates"), "{text}");
        assert!(text.contains("1"), "{text}");
        report.errors = 0;
        let (text, tone) = format_duplicate_report(&en, &report);
        assert_eq!(tone, 1);
        assert_eq!(text, en.text("dup_report_none"));

        report.cancelled = true;
        report.hashed_files = 2;
        report.candidate_files = 4;
        let (text, tone) = format_duplicate_report(&ru, &report);
        assert_eq!(tone, 2);
        assert!(text.contains("отменён"), "{text}");
        assert!(text.contains("2") && text.contains("4"), "{text}");
    }

    #[test]
    fn rows_flatten_groups_and_map_selection() {
        let s = Strings::load(Language::Ru);
        let report = sample_report();
        let (rows, total) = build_duplicate_rows(&report, &s, 300);
        assert_eq!(total, 7);
        assert_eq!(rows.len(), 7);
        assert!(rows[0].header);
        assert!(rows[0].name.contains("Группа 1"), "{}", rows[0].name);
        assert!(rows[0].name.contains("2.0 KB"), "{}", rows[0].name);
        assert!(rows[0].name.contains("2"), "{}", rows[0].name);
        assert!(rows[0].path.contains("SHA-256:"), "{}", rows[0].path);
        assert!(rows[0].path.contains(&"a".repeat(64)));
        assert!(!rows[1].header);
        assert_eq!(rows[1].name, "a.bin");
        assert_eq!(rows[1].path, "a.bin");
        assert_eq!(rows[1].size, "2.0 KB");
        assert_eq!(rows[2].path, "sub/b.bin");
        assert!(rows[3].header);
        assert_eq!(rows[4].name, "one.txt");

        // Header rows cannot be selected; file rows map to paths.
        assert_eq!(duplicate_file_at(&report, 0), None);
        assert_eq!(
            duplicate_file_at(&report, 1),
            Some(PathBuf::from("D:/Downloads/a.bin"))
        );
        assert_eq!(
            duplicate_file_at(&report, 2),
            Some(PathBuf::from("D:/Downloads/sub/b.bin"))
        );
        assert_eq!(duplicate_file_at(&report, 3), None);
        assert_eq!(
            duplicate_file_at(&report, 4),
            Some(PathBuf::from("D:/Downloads/one.txt"))
        );
        assert_eq!(
            duplicate_file_at(&report, 6),
            Some(PathBuf::from("D:/Downloads/sub/three.txt"))
        );
        assert_eq!(duplicate_file_at(&report, 7), None);

        let selected = PathBuf::from("D:/Downloads/sub/three.txt");
        assert_eq!(
            duplicate_selected_index(&report, Some(&selected), 300),
            Some(6)
        );
        assert_eq!(duplicate_selected_index(&report, Some(&selected), 6), None);
        assert_eq!(duplicate_selected_index(&report, None, 300), None);

        // Pagination cap keeps row indices aligned with the full table.
        let (limited, limited_total) = build_duplicate_rows(&report, &s, 3);
        assert_eq!(limited_total, 7);
        assert_eq!(limited.len(), 3);
        assert!(limited[0].header);
        assert_eq!(limited[2].name, "b.bin");
    }

    #[test]
    fn report_export_creates_unique_files_without_overwrite() {
        let dir = tempfile::tempdir().expect("tempdir");
        let now = Local
            .with_ymd_and_hms(2026, 12, 23, 10, 11, 12)
            .single()
            .expect("local time");
        let first = write_report_file(dir.path(), "csv", "first\n", now).expect("first");
        assert_eq!(
            first.file_name().unwrap(),
            "sorter-duplicates-20261223-101112.csv"
        );
        assert_eq!(fs::read_to_string(&first).expect("read"), "first\n");

        let second = write_report_file(dir.path(), "csv", "second\n", now).expect("second");
        assert_eq!(
            second.file_name().unwrap(),
            "sorter-duplicates-20261223-101112-2.csv"
        );
        assert_eq!(fs::read_to_string(&first).expect("read first"), "first\n");
        assert_eq!(
            fs::read_to_string(&second).expect("read second"),
            "second\n"
        );

        let txt = write_report_file(dir.path(), "txt", "text\n", now).expect("txt");
        assert_eq!(
            txt.file_name().unwrap(),
            "sorter-duplicates-20261223-101112.txt"
        );
    }
}
