//! Search queries over a folder's index (T-011).
//!
//! Name matching is done in Rust (correct Unicode case folding, regex).
//! Content matching uses SQLite FTS5 for plain case-insensitive queries and
//! an on-the-fly extraction pass for regex / case-sensitive queries.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{Local, NaiveDate, TimeZone};
use regex::{Regex, RegexBuilder};
use rusqlite::types::Value;
use rusqlite::{params_from_iter, Connection};

use crate::classify::FileType;
use crate::error::CoreError;

use super::extract::{extract_text, ContentState};
use super::index::IndexOptions;

pub const DEFAULT_SEARCH_LIMIT: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchMode {
    Name,
    Content,
    #[default]
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MatchMode {
    /// All whitespace-separated terms must match (AND).
    #[default]
    All,
    /// At least one term must match (OR).
    Any,
}

/// Search request. `limit == 0` means no limit; the default is 500.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    pub text: String,
    pub mode: SearchMode,
    pub match_mode: MatchMode,
    pub regex: bool,
    pub case_sensitive: bool,
    /// Also search `ocr_text` (reserved for T-014; empty until OCR is indexed).
    pub include_ocr: bool,
    /// Empty = all types.
    pub kinds: Vec<FileType>,
    /// Empty = all extensions; with or without a leading dot, any case.
    pub extensions: Vec<String>,
    pub date_from: Option<NaiveDate>,
    pub date_to: Option<NaiveDate>,
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    pub limit: usize,
}

impl Default for SearchQuery {
    fn default() -> Self {
        Self {
            text: String::new(),
            mode: SearchMode::Both,
            match_mode: MatchMode::All,
            regex: false,
            case_sensitive: false,
            include_ocr: false,
            kinds: Vec::new(),
            extensions: Vec::new(),
            date_from: None,
            date_to: None,
            min_size: None,
            max_size: None,
            limit: DEFAULT_SEARCH_LIMIT,
        }
    }
}

impl SearchQuery {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }
}

/// Byte range of a match inside a name or snippet (UTF-8 offsets).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchRange {
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub rel_path: String,
    pub path: PathBuf,
    pub name: String,
    pub kind: FileType,
    pub ext: String,
    pub size: u64,
    pub mtime: i64,
    pub content_state: String,
    pub matched_name: bool,
    pub matched_content: bool,
    /// Match ranges in `name` (for highlighting).
    pub name_ranges: Vec<MatchRange>,
    /// Excerpt around the first content match (FTS snippet or on-the-fly).
    pub snippet: Option<String>,
    /// Match ranges inside `snippet`.
    pub snippet_ranges: Vec<MatchRange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchResults {
    pub hits: Vec<SearchHit>,
    /// Number of matching files before applying `limit`.
    pub total_matches: usize,
    pub truncated: bool,
}

/// Progress of an on-the-fly content scan (done is 1-based).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchProgress {
    pub done: usize,
    pub total: usize,
    pub current: String,
}

#[derive(Debug, Clone)]
struct CandidateRow {
    id: i64,
    rel_path: String,
    name: String,
    ext: String,
    kind: FileType,
    size: u64,
    mtime: i64,
    content_state: String,
}

pub(crate) fn execute_search(
    conn: &Connection,
    root: &Path,
    options: IndexOptions,
    query: &SearchQuery,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(SearchProgress),
) -> Result<SearchResults, CoreError> {
    let raw_text = query.text.trim();
    if raw_text.is_empty() {
        return Ok(SearchResults::default());
    }
    let regex = if query.regex {
        Some(
            RegexBuilder::new(raw_text)
                .case_insensitive(!query.case_sensitive)
                .build()
                .map_err(|err| CoreError::InvalidInput(format!("invalid regex: {err}")))?,
        )
    } else {
        None
    };
    let terms: Vec<&str> = if query.regex {
        Vec::new()
    } else {
        raw_text.split_whitespace().collect()
    };
    if !query.regex && terms.is_empty() {
        return Ok(SearchResults::default());
    }

    let (filter_clauses, filter_values) = build_filters(query);
    let candidates = load_candidates(conn, &filter_clauses, &filter_values)?;
    let mut hits: Vec<SearchHit> = Vec::new();
    let mut hit_index: HashMap<i64, usize> = HashMap::new();

    if query.mode != SearchMode::Content {
        for row in &candidates {
            if cancel.load(Ordering::Relaxed) {
                return Err(CoreError::Cancelled);
            }
            let (matched, ranges) = match_name(&row.name, query, regex.as_ref(), &terms);
            if matched {
                hit_index.insert(row.id, hits.len());
                hits.push(make_hit(root, row, true, false, ranges, None, Vec::new()));
            }
        }
    }

    if query.mode != SearchMode::Name {
        let use_fts = !query.regex && !query.case_sensitive;
        if use_fts {
            let fts_query = build_fts_query(&terms, query.match_mode, query.include_ocr);
            let mut sql = String::from(
                "SELECT f.id, f.rel_path, f.name, f.ext, f.kind, f.size, f.mtime, \
                 f.content_state, snippet(files_fts, -1, '', '', '…', 16) \
                 FROM files_fts JOIN files f ON f.id = files_fts.rowid \
                 WHERE files_fts MATCH ?",
            );
            if !filter_clauses.is_empty() {
                sql.push_str(" AND ");
                sql.push_str(&filter_clauses.join(" AND "));
            }
            sql.push_str(" ORDER BY bm25(files_fts), f.rel_path");
            let mut values: Vec<Value> = Vec::with_capacity(filter_values.len() + 1);
            values.push(Value::Text(fts_query));
            values.extend(filter_values.iter().cloned());
            let mut stmt = conn.prepare(&sql).map_err(search_error)?;
            let rows = stmt
                .query_map(params_from_iter(values.iter()), |row| {
                    let id: i64 = row.get(0)?;
                    let rel_path: String = row.get(1)?;
                    let name: String = row.get(2)?;
                    let ext: String = row.get(3)?;
                    let kind: String = row.get(4)?;
                    let size: i64 = row.get(5)?;
                    let mtime: i64 = row.get(6)?;
                    let content_state: String = row.get(7)?;
                    let snippet: String = row.get(8)?;
                    Ok((
                        CandidateRow {
                            id,
                            rel_path,
                            name,
                            ext,
                            kind: FileType::from_id(&kind).unwrap_or(FileType::Other),
                            size: size.max(0) as u64,
                            mtime,
                            content_state,
                        },
                        snippet,
                    ))
                })
                .map_err(search_error)?;
            for row in rows {
                if cancel.load(Ordering::Relaxed) {
                    return Err(CoreError::Cancelled);
                }
                let (row, snippet) = row.map_err(search_error)?;
                let snippet = if snippet.trim().is_empty() {
                    None
                } else {
                    Some(snippet.replace(['\n', '\t'], " "))
                };
                let ranges = snippet
                    .as_deref()
                    .and_then(|text| term_ranges(text, &terms, false, MatchMode::Any))
                    .unwrap_or_default();
                if let Some(&index) = hit_index.get(&row.id) {
                    let hit = &mut hits[index];
                    hit.matched_content = true;
                    if hit.snippet.is_none() {
                        hit.snippet = snippet;
                        hit.snippet_ranges = ranges;
                    }
                } else {
                    hit_index.insert(row.id, hits.len());
                    hits.push(make_hit(
                        root,
                        &row,
                        false,
                        true,
                        Vec::new(),
                        snippet,
                        ranges,
                    ));
                }
            }
        } else {
            // Regex or case-sensitive content search: extract text on the fly.
            let total = candidates.len();
            for (position, row) in candidates.iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    return Err(CoreError::Cancelled);
                }
                let path = rel_path_to_path(root, &row.rel_path);
                let extracted = extract_text(
                    &path,
                    row.kind,
                    row.size,
                    options.max_file_size_bytes(),
                    options.max_text_bytes(),
                );
                progress(SearchProgress {
                    done: position + 1,
                    total,
                    current: row.rel_path.clone(),
                });
                if extracted.state != ContentState::Ok {
                    continue;
                }
                let Some(text) = extracted.text.as_deref() else {
                    continue;
                };
                let ranges = if let Some(regex) = regex.as_ref() {
                    let ranges: Vec<MatchRange> = regex
                        .find_iter(text)
                        .take(50)
                        .map(|matched| MatchRange {
                            start: matched.start(),
                            end: matched.end(),
                        })
                        .collect();
                    if ranges.is_empty() {
                        None
                    } else {
                        Some(ranges)
                    }
                } else {
                    term_ranges(text, &terms, query.case_sensitive, query.match_mode)
                };
                let Some(ranges) = ranges else { continue };
                let (snippet, snippet_ranges) = make_snippet(text, &ranges);
                if let Some(&index) = hit_index.get(&row.id) {
                    let hit = &mut hits[index];
                    hit.matched_content = true;
                    hit.snippet = Some(snippet);
                    hit.snippet_ranges = snippet_ranges;
                } else {
                    hit_index.insert(row.id, hits.len());
                    hits.push(make_hit(
                        root,
                        row,
                        false,
                        true,
                        Vec::new(),
                        Some(snippet),
                        snippet_ranges,
                    ));
                }
            }
        }
    }

    let total_matches = hits.len();
    let limit = if query.limit == 0 {
        usize::MAX
    } else {
        query.limit
    };
    let truncated = total_matches > limit;
    hits.truncate(limit);
    Ok(SearchResults {
        hits,
        total_matches,
        truncated,
    })
}

fn make_hit(
    root: &Path,
    row: &CandidateRow,
    matched_name: bool,
    matched_content: bool,
    name_ranges: Vec<MatchRange>,
    snippet: Option<String>,
    snippet_ranges: Vec<MatchRange>,
) -> SearchHit {
    SearchHit {
        path: rel_path_to_path(root, &row.rel_path),
        rel_path: row.rel_path.clone(),
        name: row.name.clone(),
        kind: row.kind,
        ext: row.ext.clone(),
        size: row.size,
        mtime: row.mtime,
        content_state: row.content_state.clone(),
        matched_name,
        matched_content,
        name_ranges,
        snippet,
        snippet_ranges,
    }
}

fn search_error(err: impl std::fmt::Display) -> CoreError {
    CoreError::Search(err.to_string())
}

fn rel_path_to_path(root: &Path, rel_path: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    for part in rel_path.split('/') {
        if !part.is_empty() {
            path.push(part);
        }
    }
    path
}

fn build_filters(query: &SearchQuery) -> (Vec<String>, Vec<Value>) {
    let mut clauses: Vec<String> = Vec::new();
    let mut values: Vec<Value> = Vec::new();

    if !query.kinds.is_empty() {
        let placeholders = vec!["?"; query.kinds.len()].join(", ");
        clauses.push(format!("f.kind IN ({placeholders})"));
        for kind in &query.kinds {
            values.push(Value::Text(kind.id().to_owned()));
        }
    }

    let extensions: Vec<String> = query
        .extensions
        .iter()
        .map(|ext| ext.trim().trim_start_matches('.').to_ascii_lowercase())
        .filter(|ext| !ext.is_empty())
        .collect();
    if !extensions.is_empty() {
        let placeholders = vec!["?"; extensions.len()].join(", ");
        clauses.push(format!("f.ext IN ({placeholders})"));
        for ext in extensions {
            values.push(Value::Text(ext));
        }
    }

    if let Some(from) = query.date_from {
        if let Some(timestamp) = local_day_start(from) {
            clauses.push("f.mtime >= ?".to_owned());
            values.push(Value::Integer(timestamp));
        }
    }
    if let Some(to) = query.date_to {
        if let Some(timestamp) = to.succ_opt().and_then(local_day_start) {
            clauses.push("f.mtime < ?".to_owned());
            values.push(Value::Integer(timestamp));
        }
    }
    if let Some(min_size) = query.min_size {
        clauses.push("f.size >= ?".to_owned());
        values.push(Value::Integer(min_size.min(i64::MAX as u64) as i64));
    }
    if let Some(max_size) = query.max_size {
        clauses.push("f.size <= ?".to_owned());
        values.push(Value::Integer(max_size.min(i64::MAX as u64) as i64));
    }
    (clauses, values)
}

fn local_day_start(date: NaiveDate) -> Option<i64> {
    let naive = date.and_hms_opt(0, 0, 0)?;
    Local
        .from_local_datetime(&naive)
        .earliest()
        .map(|datetime| datetime.timestamp())
}

fn load_candidates(
    conn: &Connection,
    clauses: &[String],
    values: &[Value],
) -> Result<Vec<CandidateRow>, CoreError> {
    let mut sql = String::from(
        "SELECT f.id, f.rel_path, f.name, f.ext, f.kind, f.size, f.mtime, f.content_state \
         FROM files f",
    );
    if !clauses.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(&clauses.join(" AND "));
    }
    sql.push_str(" ORDER BY f.rel_path");
    let mut stmt = conn.prepare(&sql).map_err(search_error)?;
    let rows = stmt
        .query_map(params_from_iter(values.iter()), |row| {
            let id: i64 = row.get(0)?;
            let rel_path: String = row.get(1)?;
            let name: String = row.get(2)?;
            let ext: String = row.get(3)?;
            let kind: String = row.get(4)?;
            let size: i64 = row.get(5)?;
            let mtime: i64 = row.get(6)?;
            let content_state: String = row.get(7)?;
            Ok(CandidateRow {
                id,
                rel_path,
                name,
                ext,
                kind: FileType::from_id(&kind).unwrap_or(FileType::Other),
                size: size.max(0) as u64,
                mtime,
                content_state,
            })
        })
        .map_err(search_error)?;
    let mut result = Vec::new();
    for row in rows {
        result.push(row.map_err(search_error)?);
    }
    Ok(result)
}

fn match_name(
    name: &str,
    query: &SearchQuery,
    regex: Option<&Regex>,
    terms: &[&str],
) -> (bool, Vec<MatchRange>) {
    if let Some(regex) = regex {
        let ranges: Vec<MatchRange> = regex
            .find_iter(name)
            .take(20)
            .map(|matched| MatchRange {
                start: matched.start(),
                end: matched.end(),
            })
            .collect();
        let matched = !ranges.is_empty();
        return (matched, ranges);
    }
    match term_ranges(name, terms, query.case_sensitive, query.match_mode) {
        Some(ranges) => (true, ranges),
        None => (false, Vec::new()),
    }
}

/// Finds whitespace-separated terms in `haystack` and returns merged byte
/// ranges of the matched terms, or `None` when the AND/OR condition fails.
fn term_ranges(
    haystack: &str,
    terms: &[&str],
    case_sensitive: bool,
    match_mode: MatchMode,
) -> Option<Vec<MatchRange>> {
    if terms.is_empty() {
        return None;
    }
    let folded_haystack;
    let folded_terms: Vec<String>;
    let (haystack, terms_folded): (&str, Vec<&str>) = if case_sensitive {
        (haystack, terms.to_vec())
    } else {
        folded_haystack = haystack.to_lowercase();
        folded_terms = terms
            .iter()
            .map(|term| term.to_lowercase())
            .filter(|term| !term.is_empty())
            .collect();
        (
            &folded_haystack,
            folded_terms.iter().map(String::as_str).collect(),
        )
    };
    if terms_folded.is_empty() {
        return None;
    }

    let mut ranges: Vec<MatchRange> = Vec::new();
    let mut found_terms = 0usize;
    for term in &terms_folded {
        let mut found = false;
        let mut start = 0usize;
        while let Some(offset) = haystack[start..].find(term) {
            let match_start = start + offset;
            let match_end = match_start + term.len();
            ranges.push(MatchRange {
                start: match_start,
                end: match_end,
            });
            found = true;
            start = match_end;
            if ranges.len() >= 50 {
                break;
            }
        }
        if found {
            found_terms += 1;
        }
    }
    let matched = match match_mode {
        MatchMode::All => found_terms == terms_folded.len(),
        MatchMode::Any => found_terms > 0,
    };
    if !matched {
        return None;
    }
    ranges.sort_by_key(|range| (range.start, range.end));
    ranges.dedup();
    ranges.truncate(20);
    Some(ranges)
}

fn build_fts_query(terms: &[&str], match_mode: MatchMode, include_ocr: bool) -> String {
    let parts: Vec<String> = terms
        .iter()
        .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
        .collect();
    let operator = match match_mode {
        MatchMode::All => " AND ",
        MatchMode::Any => " OR ",
    };
    let expression = parts.join(operator);
    let columns = if include_ocr {
        "{content ocr_text}"
    } else {
        "content"
    };
    format!("{columns} : ({expression})")
}

fn make_snippet(text: &str, ranges: &[MatchRange]) -> (String, Vec<MatchRange>) {
    const CONTEXT_BYTES: usize = 60;
    let Some(first) = ranges.first() else {
        return (String::new(), Vec::new());
    };
    let mut start = first.start.saturating_sub(CONTEXT_BYTES);
    while start > 0 && !text.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = (first.end + CONTEXT_BYTES * 2).min(text.len());
    while end < text.len() && !text.is_char_boundary(end) {
        end += 1;
    }
    let prefix = if start > 0 { "…" } else { "" };
    let suffix = if end < text.len() { "…" } else { "" };
    let snippet = format!("{prefix}{}{suffix}", &text[start..end]).replace(['\n', '\t'], " ");
    // Prefix/suffix are multi-byte but the replaced newlines/tabs are 1:1 bytes.
    let shift = prefix.len() as isize - start as isize;
    let snippet_ranges: Vec<MatchRange> = ranges
        .iter()
        .filter(|range| range.start >= start && range.end <= end)
        .take(20)
        .map(|range| MatchRange {
            start: (range.start as isize + shift).max(0) as usize,
            end: (range.end as isize + shift).max(0) as usize,
        })
        .collect();
    (snippet, snippet_ranges)
}

#[cfg(test)]
mod tests {
    #![allow(deprecated)]

    use super::*;
    use crate::classify::classify_name;
    use crate::paths::DataPaths;
    use crate::search::index::SearchIndex;
    use crate::search::query::{MatchMode, SearchMode, SearchQuery};
    use std::collections::BTreeMap;
    use std::fs;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn write_with_mtime(path: &Path, bytes: &[u8], unix_seconds: u64) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        fs::write(path, bytes).expect("write");
        let time = UNIX_EPOCH + Duration::from_secs(unix_seconds);
        filetime::set_file_mtime(path, filetime::FileTime::from_system_time(time))
            .expect("set mtime");
    }

    struct Fixture {
        _base: tempfile::TempDir,
        paths: DataPaths,
        root: PathBuf,
        index: SearchIndex,
    }

    fn setup() -> Fixture {
        let base = tempfile::tempdir().expect("tempdir");
        let paths = DataPaths::at(base.path().join("data"));
        let root = base.path().join("Downloads");
        fs::create_dir_all(&root).expect("mkdir root");
        // Unix times: 2024-01-15, 2024-06-01, 2025-03-10 (UTC).
        let t0 = 1_705_276_800u64; // 2024-01-15 00:00:00 UTC
        write_with_mtime(
            &root.join("2024/01/15/Документы/отчёт.txt"),
            "Отчёт о продажах за январь. Важные цифры и планы.".as_bytes(),
            t0 + 3600,
        );
        write_with_mtime(
            &root.join("2024/01/15/Документы/notes.md"),
            "Hello world notes about Rust and sorting files.".as_bytes(),
            t0 + 7200,
        );
        write_with_mtime(
            &root.join("2024/06/01/Код/main.rs"),
            "fn main() { println!(\"Rust search index\"); }".as_bytes(),
            t0 + 200 * 86_400,
        );
        write_with_mtime(
            &root.join("2025/03/10/Прочее/archive.bin"),
            &[0x00, 0x01, 0x02, 0x03],
            t0 + 420 * 86_400,
        );
        write_with_mtime(
            &root.join("2025/03/10/Документы/unique-слово.txt"),
            "Здесь встречается только уникальное слово unique once.".as_bytes(),
            t0 + 420 * 86_400 + 10,
        );
        let mut index = SearchIndex::open(&paths, &root).expect("open index");
        let report = index
            .reindex(&IndexOptions::default(), &AtomicBool::new(false), |_| {})
            .expect("reindex");
        assert_eq!(report.total_files, 5);
        assert!(!report.cancelled);
        Fixture {
            _base: base,
            paths,
            root,
            index,
        }
    }

    fn run(fixture: &Fixture, query: SearchQuery) -> SearchResults {
        let mut progress = |_| {};
        fixture
            .index
            .search(&query, &AtomicBool::new(false), &mut progress)
            .expect("search")
    }

    fn names(results: &SearchResults) -> Vec<&str> {
        results.hits.iter().map(|hit| hit.name.as_str()).collect()
    }

    #[test]
    fn empty_query_and_invalid_regex_are_handled() {
        let fixture = setup();
        let results = run(&fixture, SearchQuery::new("   "));
        assert!(results.hits.is_empty());
        assert_eq!(results.total_matches, 0);
        assert!(!results.truncated);

        let mut query = SearchQuery::new("([");
        query.regex = true;
        let mut progress = |_| {};
        let err = fixture
            .index
            .search(&query, &AtomicBool::new(false), &mut progress)
            .expect_err("invalid regex must fail");
        assert!(matches!(err, CoreError::InvalidInput(_)));
    }

    #[test]
    fn name_search_supports_case_and_regex_with_cyrillic() {
        let fixture = setup();
        // Case-insensitive Cyrillic name search.
        let mut query = SearchQuery::new("ОТЧЁТ");
        query.mode = SearchMode::Name;
        let results = run(&fixture, query);
        assert_eq!(names(&results), vec!["отчёт.txt"]);
        assert!(results.hits[0].matched_name);
        assert!(!results.hits[0].matched_content);

        // Case-sensitive: no match with different case.
        let mut query = SearchQuery::new("ОТЧЁТ");
        query.mode = SearchMode::Name;
        query.case_sensitive = true;
        assert!(run(&fixture, query).hits.is_empty());

        let mut query = SearchQuery::new("отчёт");
        query.mode = SearchMode::Name;
        query.case_sensitive = true;
        assert_eq!(run(&fixture, query).hits.len(), 1);

        // Regex by name.
        let mut query = SearchQuery::new(r"^(notes|main)\.");
        query.mode = SearchMode::Name;
        query.regex = true;
        let mut results = run(&fixture, query);
        results.hits.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(names(&results), vec!["main.rs", "notes.md"]);
        assert_eq!(
            results.hits[1].name_ranges,
            vec![MatchRange { start: 0, end: 6 }]
        );
    }

    #[test]
    fn content_search_fts_supports_words_and_or_and_snippets() {
        let fixture = setup();
        let mut query = SearchQuery::new("Rust search");
        query.mode = SearchMode::Content;
        let results = run(&fixture, query);
        assert_eq!(names(&results), vec!["main.rs"]);
        assert!(results.hits[0].matched_content);
        let snippet = results.hits[0].snippet.as_deref().expect("snippet");
        assert!(
            snippet.contains("Rust") || snippet.contains("search"),
            "{snippet}"
        );

        // AND: both terms must be in the same document.
        let mut query = SearchQuery::new("Rust January");
        query.mode = SearchMode::Content;
        assert!(run(&fixture, query).hits.is_empty());

        // OR: either term matches, ordered by relevance.
        let mut query = SearchQuery::new("Rust январь");
        query.mode = SearchMode::Content;
        query.match_mode = MatchMode::Any;
        let mut results = run(&fixture, query);
        results.hits.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(names(&results), vec!["main.rs", "notes.md", "отчёт.txt"]);

        // Case-insensitive Cyrillic content.
        let mut query = SearchQuery::new("ПРОДАЖАХ");
        query.mode = SearchMode::Content;
        let results = run(&fixture, query);
        assert_eq!(names(&results), vec!["отчёт.txt"]);
    }

    #[test]
    fn both_mode_unions_name_and_content_matches() {
        let fixture = setup();
        let mut query = SearchQuery::new("md");
        query.mode = SearchMode::Both;
        let results = run(&fixture, query);
        assert_eq!(names(&results), vec!["notes.md"]);
        let hit = &results.hits[0];
        assert!(hit.matched_name);
        assert!(!hit.matched_content);

        let mut query = SearchQuery::new("unique");
        query.mode = SearchMode::Both;
        let results = run(&fixture, query);
        assert_eq!(names(&results), vec!["unique-слово.txt"]);
        assert!(results.hits[0].matched_name);
        assert!(results.hits[0].matched_content);
    }

    #[test]
    fn on_the_fly_regex_and_case_sensitive_content_search() {
        let fixture = setup();
        let mut query = SearchQuery::new(r"fn\s+main\s*\(\)");
        query.mode = SearchMode::Content;
        query.regex = true;
        let mut progress_calls = 0usize;
        let results = fixture
            .index
            .search(&query, &AtomicBool::new(false), &mut |_| {
                progress_calls += 1;
            })
            .expect("search");
        assert_eq!(names(&results), vec!["main.rs"]);
        assert!(progress_calls >= 5);
        let snippet = results.hits[0].snippet.as_deref().expect("snippet");
        assert!(snippet.contains("fn main()"), "{snippet}");
        assert!(!results.hits[0].snippet_ranges.is_empty());

        // Case-sensitive content search finds only the exact case.
        let mut query = SearchQuery::new("println");
        query.mode = SearchMode::Content;
        query.case_sensitive = true;
        let results = run(&fixture, query);
        assert_eq!(names(&results), vec!["main.rs"]);

        let mut query = SearchQuery::new("PRINTLN");
        query.mode = SearchMode::Content;
        query.case_sensitive = true;
        assert!(run(&fixture, query).hits.is_empty());

        // Case-insensitive on-the-fly search is also possible (regex off,
        // but forced by another on-the-fly path); "Rust" is in two files.
        let mut query = SearchQuery::new("Rust");
        query.mode = SearchMode::Content;
        let mut results = run(&fixture, query);
        results.hits.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(names(&results), vec!["main.rs", "notes.md"]);

        // Case-sensitive AND/OR over content.
        let mut query = SearchQuery::new("Rust index");
        query.mode = SearchMode::Content;
        query.case_sensitive = true;
        let results = run(&fixture, query);
        assert_eq!(names(&results), vec!["main.rs"]);
        assert_eq!(results.hits[0].snippet_ranges.len(), 2);
    }

    #[test]
    fn metadata_filters_by_kind_extension_size_and_date() {
        let fixture = setup();
        let base = SearchQuery {
            text: "отчёт".to_owned(),
            mode: SearchMode::Name,
            ..SearchQuery::default()
        };

        let mut query = base.clone();
        query.kinds = vec![FileType::Documents];
        assert_eq!(run(&fixture, query).hits.len(), 1);

        let mut query = base.clone();
        query.kinds = vec![FileType::Code];
        assert!(run(&fixture, query).hits.is_empty());

        let mut query = SearchQuery::new("notes");
        query.mode = SearchMode::Name;
        query.extensions = vec![".MD".to_owned()];
        assert_eq!(run(&fixture, query).hits.len(), 1);

        let mut query = SearchQuery::new("main");
        query.mode = SearchMode::Name;
        query.extensions = vec!["txt".to_owned()];
        assert!(run(&fixture, query).hits.is_empty());

        // "." matches every file name (all fixtures have an extension).
        let mut query = SearchQuery::new(".");
        query.mode = SearchMode::Name;
        query.min_size = Some(20);
        let results = run(&fixture, query);
        assert!(results.hits.iter().all(|hit| hit.size >= 20));
        assert!(results.hits.iter().any(|hit| hit.name == "main.rs"));
        assert!(!results.hits.iter().any(|hit| hit.name == "archive.bin"));

        let mut query = SearchQuery::new(".");
        query.mode = SearchMode::Name;
        query.max_size = Some(5);
        let results = run(&fixture, query);
        assert_eq!(names(&results), vec!["archive.bin"]);
        assert!(results.hits.iter().all(|hit| hit.size <= 5));

        // Date filter: 2024-01-01..2024-01-31 (local dates).
        let mut query = SearchQuery::new(".");
        query.mode = SearchMode::Name;
        query.date_from = NaiveDate::from_ymd_opt(2024, 1, 1);
        query.date_to = NaiveDate::from_ymd_opt(2024, 1, 31);
        let results = run(&fixture, query);
        let hit_names = names(&results);
        assert!(hit_names.contains(&"отчёт.txt"));
        assert!(hit_names.contains(&"notes.md"));
        assert!(!hit_names.contains(&"main.rs"));
        assert!(!hit_names.contains(&"archive.bin"));
    }

    #[test]
    fn limit_and_truncated_flag_paginate_results() {
        let fixture = setup();
        let mut query = SearchQuery::new(".");
        query.mode = SearchMode::Name;
        query.limit = 1;
        let results = run(&fixture, query.clone());
        assert_eq!(results.total_matches, 5);
        assert_eq!(results.hits.len(), 1);
        assert!(results.truncated);

        query.limit = 0; // unlimited
        let results = run(&fixture, query);
        assert_eq!(results.hits.len(), 5);
        assert!(!results.truncated);
    }

    #[test]
    fn search_cancellation_returns_cancelled() {
        let fixture = setup();
        let cancel = AtomicBool::new(true);
        let mut progress = |_| {};
        let mut query = SearchQuery::new("Rust");
        query.mode = SearchMode::Content;
        let err = fixture
            .index
            .search(&query, &cancel, &mut progress)
            .expect_err("cancelled search");
        assert!(matches!(err, CoreError::Cancelled));

        let mut query = SearchQuery::new("Rust");
        query.mode = SearchMode::Content;
        query.regex = true;
        let err = fixture
            .index
            .search(&query, &cancel, &mut progress)
            .expect_err("cancelled regex search");
        assert!(matches!(err, CoreError::Cancelled));
    }

    #[test]
    fn index_is_stored_in_data_directory_and_supports_stats_and_clear() {
        let mut fixture = setup();
        let index_path = fixture.index.index_path().to_path_buf();
        assert!(index_path.starts_with(fixture.paths.indexes_dir()));
        assert!(index_path.extension().and_then(|e| e.to_str()) == Some("sqlite"));
        assert!(index_path.exists());
        assert!(!fixture.root.join("index.sqlite").exists());
        let stats = fixture.index.stats().expect("stats");
        assert_eq!(stats.files, 5);
        assert_eq!(stats.with_content, 4);
        assert!(stats.last_indexed_at.is_some());
        fixture.index.clear().expect("clear");
        assert_eq!(fixture.index.stats().expect("stats").files, 0);
    }

    #[test]
    fn ocr_text_column_is_used_only_when_include_ocr_is_enabled() {
        let fixture = setup();
        // Simulate OCR text stored by a future OCR pass (T-014).
        fixture
            .index
            .connection()
            .execute(
                "UPDATE files_fts SET ocr_text = 'распознанный скан документа' \
                 WHERE rowid = (SELECT id FROM files WHERE name = 'archive.bin')",
                [],
            )
            .expect("seed ocr text");

        let mut query = SearchQuery::new("распознанный");
        query.mode = SearchMode::Content;
        query.include_ocr = false;
        assert!(run(&fixture, query).hits.is_empty());

        let mut query = SearchQuery::new("распознанный");
        query.mode = SearchMode::Content;
        query.include_ocr = true;
        let results = run(&fixture, query);
        assert_eq!(names(&results), vec!["archive.bin"]);
        assert!(results.hits[0].matched_content);
        let snippet = results.hits[0].snippet.as_deref().expect("ocr snippet");
        assert!(snippet.contains("распознанный"), "{snippet}");
    }

    #[test]
    fn classify_name_fixture_sanity() {
        // Ensure the test fixture paths use expected classifier kinds.
        let overrides = BTreeMap::new();
        assert_eq!(classify_name("отчёт.txt", &overrides), FileType::Documents);
        assert_eq!(classify_name("main.rs", &overrides), FileType::Code);
        assert_eq!(
            classify_name("archive.bin", &overrides),
            FileType::Executables
        );
        let _ = SystemTime::now();
    }
}
