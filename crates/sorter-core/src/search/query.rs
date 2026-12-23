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
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};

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
    /// Also search `ocr_text` recognized for photos (T-014).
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
    options: &IndexOptions,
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

    if query.mode != SearchMode::Name && options.include_content {
        let use_fts = !query.regex && !query.case_sensitive;
        if use_fts {
            let fts_query = build_fts_query(&terms, query.match_mode, query.include_ocr);
            let mut sql = String::from(
                "SELECT f.id, f.rel_path, f.name, f.ext, f.kind, f.size, f.mtime, \
                 f.content_state, snippet(files_fts, -1, char(1), char(2), '…', 16) \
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
                let (row, raw_snippet) = row.map_err(search_error)?;
                let (clean_snippet, ranges) = parse_marked_snippet(&raw_snippet);
                let snippet = if clean_snippet.trim().is_empty() {
                    None
                } else {
                    Some(clean_snippet)
                };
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
                let text: Option<String> = if row.kind == FileType::Photo {
                    if query.include_ocr {
                        let ocr = load_ocr_text(conn, row.id)?;
                        if ocr.trim().is_empty() {
                            None
                        } else {
                            Some(ocr)
                        }
                    } else {
                        None
                    }
                } else {
                    let path = rel_path_to_path(root, &row.rel_path);
                    let extracted = extract_text(
                        &path,
                        row.kind,
                        row.size,
                        options.max_file_size_bytes(),
                        options.max_text_bytes(),
                    );
                    if extracted.state == ContentState::Ok {
                        extracted.text
                    } else {
                        None
                    }
                };
                progress(SearchProgress {
                    done: position + 1,
                    total,
                    current: row.rel_path.clone(),
                });
                let Some(text) = text.as_deref() else {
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
        // Only single normal path components are allowed: a corrupted index or
        // a bad relocation entry must never escape the indexed root.
        if part.is_empty() || part == "." || part == ".." || part.contains('\\') {
            continue;
        }
        let mut components = Path::new(part).components();
        if matches!(components.next(), Some(std::path::Component::Normal(_)))
            && components.next().is_none()
        {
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
        let mut ext_clauses = Vec::with_capacity(extensions.len());
        for ext in extensions {
            if ext.contains('.') {
                ext_clauses.push("lower(f.name) LIKE ? ESCAPE '\\'".to_owned());
                values.push(Value::Text(format!("%.{}", escape_like(&ext))));
            } else {
                ext_clauses.push("f.ext = ?".to_owned());
                values.push(Value::Text(ext));
            }
        }
        clauses.push(format!("({})", ext_clauses.join(" OR ")));
    } else if !query.extensions.is_empty() {
        // A non-empty extension filter with only empty/dot tokens matches
        // nothing rather than silently disabling the filter.
        clauses.push("0".to_owned());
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

/// Escapes LIKE wildcards so compound extensions like `tar.gz` or user input
/// containing `%`/`_` are matched literally.
fn escape_like(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

fn local_day_start(date: NaiveDate) -> Option<i64> {
    let naive = date.and_hms_opt(0, 0, 0)?;
    Local
        .from_local_datetime(&naive)
        .earliest()
        .map(|datetime| datetime.timestamp())
}

fn load_ocr_text(conn: &Connection, id: i64) -> Result<String, CoreError> {
    conn.query_row(
        "SELECT ocr_text FROM files_fts WHERE rowid = ?1",
        params![id],
        |row| row.get::<_, String>(0),
    )
    .optional()
    .map(|value| value.unwrap_or_default())
    .map_err(search_error)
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
    let (search_text, terms_folded, original): (&str, Vec<&str>, Option<&str>) = if case_sensitive {
        (haystack, terms.to_vec(), None)
    } else {
        folded_haystack = haystack.to_lowercase();
        folded_terms = terms
            .iter()
            .map(|term| term.to_lowercase())
            .filter(|term| !term.is_empty())
            .collect();
        let folded_refs: Vec<&str> = folded_terms.iter().map(String::as_str).collect();
        (&folded_haystack, folded_refs, Some(haystack))
    };
    if terms_folded.is_empty() {
        return None;
    }

    let mut ranges: Vec<MatchRange> = Vec::new();
    let mut found_terms = 0usize;
    for term in &terms_folded {
        let mut found = false;
        let mut start = 0usize;
        while let Some(offset) = search_text[start..].find(term) {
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
    if let Some(original) = original {
        if search_text.len() != original.len() {
            ranges = map_folded_ranges(original, &ranges);
        }
    }
    Some(ranges)
}

/// Maps byte ranges found in `text.to_lowercase()` back to the original text.
/// Length-changing case mappings (for example `İ` -> `i` + combining dot or
/// `K` -> `k`) would otherwise yield misplaced or out-of-bounds highlights.
fn map_folded_ranges(original: &str, ranges: &[MatchRange]) -> Vec<MatchRange> {
    // (folded_start, folded_end, original_start, original_end) per char.
    let mut spans: Vec<(usize, usize, usize, usize)> = Vec::new();
    let mut folded_len = 0usize;
    for (orig_start, ch) in original.char_indices() {
        let orig_end = orig_start + ch.len_utf8();
        let lower_len: usize = ch.to_lowercase().map(char::len_utf8).sum();
        spans.push((folded_len, folded_len + lower_len, orig_start, orig_end));
        folded_len += lower_len;
    }
    let map_offset = |offset: usize, is_end: bool| -> usize {
        if offset >= folded_len {
            return original.len();
        }
        let idx = match spans.binary_search_by_key(&offset, |span| span.0) {
            Ok(index) => index,
            Err(0) => 0,
            Err(index) => index - 1,
        };
        let (folded_start, folded_end, orig_start, orig_end) = spans[idx];
        if offset == folded_start {
            orig_start
        } else if offset >= folded_end || is_end {
            orig_end
        } else {
            orig_start
        }
    };
    let mut mapped: Vec<MatchRange> = ranges
        .iter()
        .filter_map(|range| {
            let start = map_offset(range.start, false);
            let end = map_offset(range.end, true);
            if start < end
                && end <= original.len()
                && original.is_char_boundary(start)
                && original.is_char_boundary(end)
            {
                Some(MatchRange { start, end })
            } else {
                None
            }
        })
        .collect();
    mapped.sort_by_key(|range| (range.start, range.end));
    mapped.dedup();
    mapped
}

const SNIPPET_MARK_START: char = '\u{1}';
const SNIPPET_MARK_END: char = '\u{2}';

/// Removes FTS5 highlight markers from a snippet and returns highlight ranges
/// inside the cleaned snippet. Markers wrap the exact tokens matched by FTS5,
/// so highlighting does not depend on substring matching.
fn parse_marked_snippet(raw: &str) -> (String, Vec<MatchRange>) {
    let mut text = String::with_capacity(raw.len());
    let mut ranges = Vec::new();
    let mut mark_start: Option<usize> = None;
    for ch in raw.chars() {
        match ch {
            SNIPPET_MARK_START => mark_start = Some(text.len()),
            SNIPPET_MARK_END => {
                if let Some(start) = mark_start.take() {
                    if text.len() > start {
                        ranges.push(MatchRange {
                            start,
                            end: text.len(),
                        });
                    }
                }
            }
            '\n' | '\t' => text.push(' '),
            _ => text.push(ch),
        }
    }
    (text, ranges)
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
    use std::time::{Duration, UNIX_EPOCH};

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
        // Simulate OCR text stored by the OCR pass for a regular archive row.
        fixture
            .index
            .connection()
            .execute(
                "UPDATE files_fts SET ocr_text = 'распознанный скан документа' \
                 WHERE rowid = (SELECT id FROM files WHERE name = 'archive.bin')",
                [],
            )
            .expect("seed ocr text");
        // Also seed a photo row with its recognized text (T-014).
        fixture
            .index
            .connection()
            .execute(
                "INSERT INTO files (rel_path, name, ext, kind, size, mtime, content_state, indexed_at) \
                 VALUES ('scan.png', 'scan.png', 'png', 'photo', 123, 0, 'ocr_ok', 0)",
                [],
            )
            .expect("seed photo row");
        fixture
            .index
            .connection()
            .execute(
                "INSERT INTO files_fts (rowid, name, content, ocr_text) \
                 SELECT id, name, '', 'scan text recognized' FROM files WHERE name = 'scan.png'",
                [],
            )
            .expect("seed photo ocr text");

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

        // On-the-fly regex/case-sensitive search uses stored OCR text for
        // photos only when include_ocr is enabled.
        let mut query = SearchQuery::new("scan\\s+text");
        query.mode = SearchMode::Content;
        query.regex = true;
        query.include_ocr = false;
        assert!(run(&fixture, query).hits.is_empty());

        let mut query = SearchQuery::new("scan\\s+text");
        query.mode = SearchMode::Content;
        query.regex = true;
        query.include_ocr = true;
        let results = run(&fixture, query);
        assert_eq!(names(&results), vec!["scan.png"]);
        assert_eq!(results.hits[0].content_state, "ocr_ok");
        let snippet = results.hits[0]
            .snippet
            .as_deref()
            .expect("ocr regex snippet");
        assert!(snippet.contains("scan text"), "{snippet}");

        let mut query = SearchQuery::new("scan text");
        query.mode = SearchMode::Content;
        query.case_sensitive = true;
        query.include_ocr = true;
        let results = run(&fixture, query);
        assert_eq!(names(&results), vec!["scan.png"]);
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
    }

    #[test]
    fn content_search_respects_disabled_content_indexing() {
        let mut fixture = setup();
        let disabled = IndexOptions {
            include_content: false,
            ..IndexOptions::default()
        };
        fixture
            .index
            .reindex(&disabled, &AtomicBool::new(false), |_| {})
            .expect("reindex without content");

        for (regex, case_sensitive) in [(false, true), (true, false)] {
            let mut query = SearchQuery::new("Rust");
            query.mode = SearchMode::Content;
            query.regex = regex;
            query.case_sensitive = case_sensitive;
            assert!(
                run(&fixture, query).hits.is_empty(),
                "on-the-fly content search must be skipped when index_content is off \
                 (regex={regex}, case={case_sensitive})"
            );
        }

        // Names remain searchable even when content indexing is disabled.
        let mut query = SearchQuery::new("main");
        query.mode = SearchMode::Name;
        assert_eq!(names(&run(&fixture, query)), vec!["main.rs"]);
    }

    #[test]
    fn compound_extensions_match_literally_and_escape_like_wildcards() {
        let mut fixture = setup();
        write_with_mtime(
            &fixture.root.join("backup.tar.gz"),
            b"compressed payload",
            1_705_276_800u64 + 10,
        );
        fixture
            .index
            .reindex(&IndexOptions::default(), &AtomicBool::new(false), |_| {})
            .expect("reindex with archive");

        let mut query = SearchQuery::new("backup");
        query.mode = SearchMode::Name;
        query.extensions = vec![".TAR.GZ".to_owned()];
        assert_eq!(names(&run(&fixture, query)), vec!["backup.tar.gz"]);

        let mut query = SearchQuery::new("backup");
        query.mode = SearchMode::Name;
        query.extensions = vec!["gz".to_owned()];
        assert_eq!(names(&run(&fixture, query)), vec!["backup.tar.gz"]);

        // LIKE wildcards in extension tokens are matched literally.
        let mut query = SearchQuery::new("backup");
        query.mode = SearchMode::Name;
        query.extensions = vec!["t_r.gz".to_owned()];
        assert!(run(&fixture, query).hits.is_empty());

        let mut query = SearchQuery::new("notes");
        query.mode = SearchMode::Name;
        query.extensions = vec!["%.md".to_owned()];
        assert!(run(&fixture, query).hits.is_empty());

        // A non-empty filter made only of dots/spaces matches nothing.
        let mut query = SearchQuery::new("notes");
        query.mode = SearchMode::Name;
        query.extensions = vec![".".to_owned()];
        assert!(run(&fixture, query).hits.is_empty());
    }

    #[test]
    fn case_fold_highlight_ranges_stay_within_original_text() {
        let mut fixture = setup();
        write_with_mtime(
            &fixture.root.join("İabcX.txt"),
            b"content with tailneedle",
            1_705_276_800u64 + 20,
        );
        write_with_mtime(
            &fixture.root.join("Kelvin.md"),
            b"content with tailneedle",
            1_705_276_800u64 + 21,
        );
        fixture
            .index
            .reindex(&IndexOptions::default(), &AtomicBool::new(false), |_| {})
            .expect("reindex unicode names");

        for (term, expected_name, expected_highlight) in [
            ("abcx", "İabcX.txt", "abcX"),
            ("kelvin", "Kelvin.md", "Kelvin"),
        ] {
            let mut query = SearchQuery::new(term);
            query.mode = SearchMode::Name;
            let results = run(&fixture, query);
            let hit = results
                .hits
                .iter()
                .find(|hit| hit.name == expected_name)
                .unwrap_or_else(|| panic!("{expected_name} must match {term}"));
            assert!(!hit.name_ranges.is_empty());
            for range in &hit.name_ranges {
                assert!(range.end <= hit.name.len());
                assert!(hit.name.is_char_boundary(range.start));
                assert!(hit.name.is_char_boundary(range.end));
            }
            let highlighted: String = hit
                .name_ranges
                .iter()
                .map(|range| &hit.name[range.start..range.end])
                .collect();
            assert_eq!(highlighted, expected_highlight);
        }

        // On-the-fly content snippets use original offsets as well.
        write_with_mtime(
            &fixture.root.join("upper.txt"),
            b"prefix TAILNEEDLE suffix",
            1_705_276_800u64 + 22,
        );
        fixture
            .index
            .reindex(&IndexOptions::default(), &AtomicBool::new(false), |_| {})
            .expect("reindex content file");
        let mut query = SearchQuery::new("tailneedle");
        query.mode = SearchMode::Content;
        query.regex = true; // on-the-fly path; regex is case-insensitive by default
        let results = run(&fixture, query);
        let hit = results
            .hits
            .iter()
            .find(|hit| hit.name == "upper.txt")
            .expect("regex content hit");
        let snippet = hit.snippet.as_deref().expect("snippet");
        assert!(!hit.snippet_ranges.is_empty());
        for range in &hit.snippet_ranges {
            assert!(range.end <= snippet.len());
            assert!(snippet.is_char_boundary(range.start));
            assert!(snippet.is_char_boundary(range.end));
            assert_eq!(snippet[range.start..range.end].to_lowercase(), "tailneedle");
        }
    }

    #[test]
    fn fts_snippet_highlights_matched_tokens_only() {
        let mut fixture = setup();
        write_with_mtime(
            &fixture.root.join("trust.txt"),
            b"a trusty rust belt",
            1_705_276_800u64 + 30,
        );
        fixture
            .index
            .reindex(&IndexOptions::default(), &AtomicBool::new(false), |_| {})
            .expect("reindex");

        let mut query = SearchQuery::new("rust");
        query.mode = SearchMode::Content;
        let results = run(&fixture, query);
        let hit = results
            .hits
            .iter()
            .find(|hit| hit.name == "trust.txt")
            .expect("content hit");
        let snippet = hit.snippet.as_deref().expect("snippet");
        assert!(!hit.snippet_ranges.is_empty());
        let highlighted: Vec<&str> = hit
            .snippet_ranges
            .iter()
            .map(|range| &snippet[range.start..range.end])
            .collect();
        assert_eq!(highlighted, vec!["rust"]);
        assert!(!snippet.contains('\u{1}') && !snippet.contains('\u{2}'));
    }

    #[test]
    fn unsafe_relative_paths_cannot_escape_the_index_root() {
        let root = Path::new("/tmp/sorter-root");
        assert_eq!(
            rel_path_to_path(root, "../outside.txt"),
            root.join("outside.txt")
        );
        assert_eq!(
            rel_path_to_path(root, "a/../../outside.txt"),
            root.join("a").join("outside.txt")
        );
        assert_eq!(
            rel_path_to_path(root, "/etc/passwd"),
            root.join("etc/passwd")
        );

        // Corrupted index rows with parent-dir segments must not read files
        // outside the indexed root during on-the-fly search.
        let fixture = setup();
        let outside = fixture._base.path().join("outside-secret.txt");
        std::fs::write(&outside, "outside secret token").expect("write outside");
        fixture
            .index
            .connection()
            .execute(
                "INSERT INTO files (rel_path, name, ext, kind, size, mtime, ctime, content_state, content_error, indexed_at) \
                 VALUES ('../outside-secret.txt', 'outside-secret.txt', 'txt', 'documents', 20, 0, 0, 'ok', NULL, 0)",
                [],
            )
            .expect("insert bad row");
        fixture
            .index
            .connection()
            .execute(
                "INSERT INTO files_fts (rowid, name, content, ocr_text) \
                 SELECT id, name, 'outside secret token', '' FROM files WHERE rel_path = '../outside-secret.txt'",
                [],
            )
            .expect("insert bad fts row");

        let mut query = SearchQuery::new("outside secret");
        query.mode = SearchMode::Content;
        query.case_sensitive = true; // on-the-fly extraction of each row
        let results = run(&fixture, query);
        assert!(results
            .hits
            .iter()
            .all(|hit| !hit.rel_path.contains("outside-secret")));
    }
}
