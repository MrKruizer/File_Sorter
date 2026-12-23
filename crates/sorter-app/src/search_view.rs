//! Pure helpers for the Search tab (testable without a GUI): filter
//! parsing, match highlighting segments and status formatting.

use chrono::{DateTime, Local, NaiveDate, TimeZone};
use sorter_core::classify::FileType;
use sorter_core::config::FolderLanguage;
use sorter_core::search::index::{IndexReport, IndexStats};
use sorter_core::search::query::{MatchRange, SearchHit};

use crate::i18n::{Language, Strings};

/// Result row highlight: before, first match, between, second match, after.
pub type Segments = [String; 5];

/// Splits an extension filter string (`*.pdf, docx; .TXT`) into lower-case
/// extension tokens without dots, preserving order and removing duplicates.
pub fn parse_extensions(text: &str) -> Vec<String> {
    let mut result = Vec::new();
    for part in text.split(|c: char| c == ',' || c == ';' || c.is_whitespace()) {
        let token = part
            .trim()
            .trim_start_matches(['*', '.'])
            .to_ascii_lowercase();
        if token.is_empty()
            || token.contains(['*', '?', '/', '\\'])
            || result.iter().any(|existing| existing == &token)
        {
            continue;
        }
        result.push(token);
    }
    result
}

/// Parses an optional date (`YYYY-MM-DD`, `DD.MM.YYYY`, `DD/MM/YYYY`).
pub fn parse_date(text: &str) -> Result<Option<NaiveDate>, ()> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    for format in ["%Y-%m-%d", "%d.%m.%Y", "%d/%m/%Y"] {
        if let Ok(date) = NaiveDate::parse_from_str(trimmed, format) {
            return Ok(Some(date));
        }
    }
    Err(())
}

/// Parses an optional size in kilobytes and converts it to bytes.
pub fn parse_size_kb(text: &str) -> Result<Option<u64>, ()> {
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return Ok(None);
    }
    let kb: u64 = compact.parse().map_err(|_| ())?;
    kb.checked_mul(1024).map(Some).ok_or(())
}

/// Formats a unix timestamp in local time: `DD.MM.YYYY HH:MM` (RU) or
/// `YYYY-MM-DD HH:MM` (EN).
pub fn format_index_time(timestamp: i64, language: Language) -> String {
    let Some(datetime) = Local.timestamp_opt(timestamp, 0).single() else {
        return "—".to_owned();
    };
    let dt: DateTime<Local> = datetime;
    match language {
        Language::Ru => dt.format("%d.%m.%Y %H:%M").to_string(),
        Language::En => dt.format("%Y-%m-%d %H:%M").to_string(),
    }
}

/// Status line of the selected folder's index.
pub fn format_index_status(s: &Strings, language: Language, stats: &IndexStats) -> String {
    if stats.files == 0 && stats.last_indexed_at.is_none() {
        return s.text("search_index_empty");
    }
    let files = stats.files.to_string();
    let content = stats.with_content.to_string();
    match stats.last_indexed_at {
        Some(timestamp) => s.format(
            "search_index_stats",
            &[
                ("files", &files),
                ("content", &content),
                ("time", &format_index_time(timestamp, language)),
            ],
        ),
        None => s.format(
            "search_index_stats_partial",
            &[("files", &files), ("content", &content)],
        ),
    }
}

/// Notification text and tone after an indexing run.
pub fn format_index_report(s: &Strings, report: &IndexReport) -> (String, i32) {
    if report.ocr_timed_out {
        let processed = report.added_or_updated.saturating_add(report.unchanged);
        return (
            s.format(
                "search_index_ocr_timeout",
                &[
                    ("done", &processed.to_string()),
                    ("total", &report.total_files.to_string()),
                ],
            ),
            2,
        );
    }
    if report.cancelled {
        let processed = report.added_or_updated.saturating_add(report.unchanged);
        return (
            s.format(
                "search_index_cancelled",
                &[
                    ("done", &processed.to_string()),
                    ("total", &report.total_files.to_string()),
                ],
            ),
            2,
        );
    }
    if report.added_or_updated == 0 && report.errors == 0 {
        return (
            s.format(
                "search_index_actual",
                &[("files", &report.total_files.to_string())],
            ),
            1,
        );
    }
    let tone = if report.errors > 0 { 2 } else { 1 };
    (
        s.format(
            "search_index_updated",
            &[
                ("files", &report.total_files.to_string()),
                ("updated", &report.added_or_updated.to_string()),
                ("content", &report.extracted.to_string()),
                ("errors", &report.errors.to_string()),
            ],
        ),
        tone,
    )
}

/// Splits `text` around the first two match ranges. Ranges are validated,
/// sorted and merged; invalid or out-of-bounds ranges are ignored.
pub fn highlight_segments(text: &str, ranges: &[MatchRange]) -> Segments {
    let mut empty: Segments = Default::default();
    let mut cleaned: Vec<MatchRange> = ranges
        .iter()
        .copied()
        .filter(|range| {
            range.start < range.end
                && range.end <= text.len()
                && text.is_char_boundary(range.start)
                && text.is_char_boundary(range.end)
        })
        .collect();
    cleaned.sort_by_key(|range| (range.start, range.end));
    let mut merged: Vec<MatchRange> = Vec::new();
    for range in cleaned {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => {
                if range.end > last.end {
                    last.end = range.end;
                }
            }
            _ => merged.push(range),
        }
    }
    merged.truncate(2);
    match merged.as_slice() {
        [] => {
            empty[0] = text.to_owned();
        }
        [first] => {
            empty[0] = text[..first.start].to_owned();
            empty[1] = text[first.start..first.end].to_owned();
            empty[4] = text[first.end..].to_owned();
        }
        [first, second] => {
            empty[0] = text[..first.start].to_owned();
            empty[1] = text[first.start..first.end].to_owned();
            empty[2] = text[first.end..second.start].to_owned();
            empty[3] = text[second.start..second.end].to_owned();
            empty[4] = text[second.end..].to_owned();
        }
        _ => unreachable!("merged is truncated to two ranges"),
    }
    empty
}

/// Segments for the name and snippet cells of a result row.
pub fn hit_segments(hit: &SearchHit, s: &Strings) -> (Segments, Segments) {
    let name = highlight_segments(&hit.name, &hit.name_ranges);
    let snippet = match hit.snippet.as_deref() {
        Some(text) if !text.is_empty() => highlight_segments(text, &hit.snippet_ranges),
        _ if hit.matched_name => {
            let mut segments: Segments = Default::default();
            segments[0] = s.text("search_name_match");
            segments
        }
        _ => {
            let mut segments: Segments = Default::default();
            segments[0] = "—".to_owned();
            segments
        }
    };
    (name, snippet)
}

/// Labels for the type filter dropdown: all types plus 16 file groups.
pub fn type_filter_labels(s: &Strings, folder_language: FolderLanguage) -> Vec<String> {
    let mut labels = vec![s.text("search_all_types")];
    labels.extend(
        FileType::FILTER_GROUPS
            .iter()
            .map(|ty| ty.folder_name(folder_language).to_owned()),
    );
    labels
}

/// Maps a dropdown index (0 = all) to a file type filter.
pub fn type_filter_at(index: usize) -> Option<FileType> {
    if index == 0 {
        None
    } else {
        FileType::FILTER_GROUPS.get(index - 1).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn sample_stats(files: usize, content: usize, time: Option<i64>) -> IndexStats {
        IndexStats {
            root: PathBuf::from("D:/Downloads"),
            files,
            with_content: content,
            last_indexed_at: time,
        }
    }

    #[test]
    fn extensions_are_parsed_normalized_and_deduplicated() {
        assert_eq!(
            parse_extensions(" *.PDF, .docx; txt  *.pdf \t md "),
            vec!["pdf", "docx", "txt", "md"]
        );
        assert!(parse_extensions("  , ; . ").is_empty());
        assert_eq!(parse_extensions("*.tar.gz"), vec!["tar.gz"]);
    }

    #[test]
    fn dates_accept_common_formats_and_reject_garbage() {
        assert_eq!(parse_date("   "), Ok(None));
        assert_eq!(
            parse_date("2024-02-29"),
            Ok(Some(NaiveDate::from_ymd_opt(2024, 2, 29).unwrap()))
        );
        assert_eq!(
            parse_date("29.02.2024"),
            Ok(Some(NaiveDate::from_ymd_opt(2024, 2, 29).unwrap()))
        );
        assert_eq!(
            parse_date("01/03/2026"),
            Ok(Some(NaiveDate::from_ymd_opt(2026, 3, 1).unwrap()))
        );
        assert_eq!(parse_date("2023-02-29"), Err(()));
        assert_eq!(parse_date("вчера"), Err(()));
    }

    #[test]
    fn sizes_are_parsed_in_kilobytes_and_checked() {
        assert_eq!(parse_size_kb("  "), Ok(None));
        assert_eq!(parse_size_kb("0"), Ok(Some(0)));
        assert_eq!(parse_size_kb("2"), Ok(Some(2048)));
        assert_eq!(parse_size_kb("1 024"), Ok(Some(1_048_576)));
        assert_eq!(parse_size_kb("-1"), Err(()));
        assert_eq!(parse_size_kb("1.5"), Err(()));
        assert_eq!(parse_size_kb("99999999999999999999"), Err(()));
    }

    #[test]
    fn highlight_segments_handle_unicode_merging_and_limits() {
        let text = "Отчёт о продажах и планах";
        let first = text.find("Отчёт").unwrap();
        let second = text.find("продажах").unwrap();
        let segments = highlight_segments(
            text,
            &[
                MatchRange {
                    start: second,
                    end: second + "продажах".len(),
                },
                MatchRange {
                    start: first,
                    end: first + "Отчёт".len(),
                },
            ],
        );
        assert_eq!(segments[0], "");
        assert_eq!(segments[1], "Отчёт");
        assert_eq!(segments[2], " о ");
        assert_eq!(segments[3], "продажах");
        assert_eq!(segments[4], " и планах");

        // Overlapping and adjacent ranges are merged; extra matches are cut.
        let text = "abcdefgh";
        let segments = highlight_segments(
            text,
            &[
                MatchRange { start: 1, end: 4 },
                MatchRange { start: 3, end: 5 },
                MatchRange { start: 6, end: 7 },
                MatchRange { start: 0, end: 0 },
                MatchRange { start: 0, end: 100 },
            ],
        );
        assert_eq!(segments, ["a", "bcde", "f", "g", "h"]);

        // No ranges keeps the whole text; broken UTF-8 bounds are ignored.
        let segments = highlight_segments("Привет", &[MatchRange { start: 1, end: 3 }]);
        assert_eq!(segments[0], "Привет");
        assert!(segments[1..].iter().all(String::is_empty));
    }

    #[test]
    fn hit_segments_use_snippet_or_name_match_fallback() {
        let s = Strings::load(Language::Ru);
        let mut hit = SearchHit {
            rel_path: "2024/01/15/Документы/note.txt".to_owned(),
            path: PathBuf::from("D:/Downloads/2024/01/15/Документы/note.txt"),
            name: "note.txt".to_owned(),
            kind: FileType::Documents,
            ext: "txt".to_owned(),
            size: 10,
            mtime: 0,
            content_state: "ok".to_owned(),
            matched_name: true,
            matched_content: false,
            name_ranges: vec![MatchRange { start: 0, end: 4 }],
            snippet: Some("важный note в тексте".to_owned()),
            snippet_ranges: vec![MatchRange {
                start: "важный ".len(),
                end: "важный note".len(),
            }],
        };
        let (name, snippet) = hit_segments(&hit, &s);
        assert_eq!(name, ["", "note", "", "", ".txt"]);
        assert_eq!(snippet[0], "важный ");
        assert_eq!(snippet[1], "note");
        assert_eq!(snippet[4], " в тексте");

        hit.snippet = None;
        hit.matched_content = false;
        let (_, snippet) = hit_segments(&hit, &s);
        assert_eq!(snippet[0], s.text("search_name_match"));

        hit.matched_name = false;
        let (_, snippet) = hit_segments(&hit, &s);
        assert_eq!(snippet[0], "—");
    }

    #[test]
    fn index_status_and_report_are_formatted() {
        let ru = Strings::load(Language::Ru);
        let en = Strings::load(Language::En);
        let empty = sample_stats(0, 0, None);
        assert_eq!(
            format_index_status(&ru, Language::Ru, &empty),
            "Индекс пуст — нажмите «Обновить индекс»."
        );
        let partial = sample_stats(3, 2, None);
        let partial_text = format_index_status(&en, Language::En, &partial);
        assert!(partial_text.contains("Index: 3 files"), "{partial_text}");
        assert!(partial_text.contains("not finished"), "{partial_text}");

        let full = sample_stats(10, 7, Some(1_700_000_000));
        let ru_text = format_index_status(&ru, Language::Ru, &full);
        let en_text = format_index_status(&en, Language::En, &full);
        assert!(ru_text.contains("10"), "{ru_text}");
        assert!(ru_text.contains("7"), "{ru_text}");
        assert!(en_text.contains("Index: 10 files"), "{en_text}");

        let mut report = IndexReport {
            total_files: 10,
            added_or_updated: 4,
            extracted: 3,
            unchanged: 0,
            removed: 1,
            errors: 1,
            cancelled: false,
            ocr_timed_out: false,
            elapsed_ms: 10,
        };
        let (text, tone) = format_index_report(&ru, &report);
        assert_eq!(tone, 2);
        assert!(
            text.contains("10") && text.contains("4") && text.contains("1"),
            "{text}"
        );

        report.added_or_updated = 0;
        report.errors = 0;
        let (text, tone) = format_index_report(&en, &report);
        assert_eq!(tone, 1);
        assert!(text.contains("up to date"), "{text}");

        // Scan errors without updates must still be reported as a warning.
        report.errors = 2;
        let (text, tone) = format_index_report(&en, &report);
        assert_eq!(tone, 2);
        assert!(text.contains("errors 2"), "{text}");

        report.cancelled = true;
        report.added_or_updated = 2;
        report.unchanged = 3;
        let (text, tone) = format_index_report(&ru, &report);
        assert_eq!(tone, 2);
        assert!(text.contains("обработано 5 из 10"), "{text}");

        // OCR timeout has a dedicated message even though it cancels the run.
        report.ocr_timed_out = true;
        let (text, tone) = format_index_report(&ru, &report);
        assert_eq!(tone, 2);
        assert!(text.contains("лимит OCR 10 минут"), "{text}");
        assert!(text.contains("обработано 5 из 10"), "{text}");
        let (text, tone) = format_index_report(&en, &report);
        assert_eq!(tone, 2);
        assert!(text.contains("10-minute OCR limit"), "{text}");
    }

    #[test]
    fn type_filter_labels_and_indices_follow_groups() {
        let ru = Strings::load(Language::Ru);
        let en = Strings::load(Language::En);
        let labels = type_filter_labels(&ru, FolderLanguage::Ru);
        assert_eq!(labels.len(), 17);
        assert_eq!(labels[0], "Все типы");
        assert_eq!(
            labels[1],
            FileType::FILTER_GROUPS[0].folder_name(FolderLanguage::Ru)
        );
        let labels_en = type_filter_labels(&en, FolderLanguage::En);
        assert_eq!(labels_en[0], "All types");
        assert_eq!(labels_en[1], "Photos");
        assert_eq!(type_filter_at(0), None);
        assert_eq!(type_filter_at(1), Some(FileType::FILTER_GROUPS[0]));
        assert_eq!(type_filter_at(16), Some(FileType::FILTER_GROUPS[15]));
        assert_eq!(type_filter_at(17), None);
    }
}
