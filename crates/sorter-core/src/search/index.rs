//! SQLite FTS5 search index stored in the application data directory.
//!
//! One index file per saved parent folder: `<data>/indexes/<hash>.sqlite`.
//! The index is built read-only over the user's files and can be updated
//! incrementally (unchanged files are not re-extracted).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, ErrorCode, OptionalExtension};
use sha2::{Digest, Sha256};

use crate::classify::{classify_name, FileType};
use crate::error::CoreError;
use crate::paths::{is_case_insensitive_fs, normalize_path, path_key, DataPaths};

use super::extract::{
    extension_of, extract_text, ContentState, DEFAULT_MAX_FILE_SIZE_MB, DEFAULT_MAX_TEXT_KB,
};
use super::ocr::{OcrAvailability, OcrOutcome, OcrTool, OCR_PASS_LIMIT_SECS};
use super::query::{execute_search, SearchProgress, SearchQuery, SearchResults};

pub const SEARCH_SCHEMA_VERSION: &str = "1";
pub const SEARCH_INDEXER_VERSION: &str = "1";

const BATCH_SIZE: usize = 100;

/// Options controlling what is stored in the index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexOptions {
    /// Extract and index file contents (`FolderSettings::search.index_content`).
    pub include_content: bool,
    /// Files larger than this are not opened (`max_file_size_mb`).
    pub max_file_size_mb: u64,
    /// Maximum extracted text per file in kilobytes (`max_text_kb`).
    pub max_text_kb: usize,
    /// Run local Tesseract OCR for photo files (`FolderSettings::search.ocr_enabled`).
    pub ocr_enabled: bool,
    /// Tesseract languages, for example `rus+eng` (`FolderSettings::search.ocr_languages`).
    pub ocr_languages: String,
}

impl Default for IndexOptions {
    fn default() -> Self {
        Self {
            include_content: true,
            max_file_size_mb: DEFAULT_MAX_FILE_SIZE_MB,
            max_text_kb: DEFAULT_MAX_TEXT_KB,
            ocr_enabled: false,
            ocr_languages: "rus+eng".to_owned(),
        }
    }
}

impl IndexOptions {
    pub fn max_file_size_bytes(&self) -> u64 {
        self.max_file_size_mb.max(1).saturating_mul(1024 * 1024)
    }

    pub fn max_text_bytes(&self) -> usize {
        self.max_text_kb.max(1).saturating_mul(1024)
    }
}

/// Progress of an indexing run (`done` is 1-based after processing a file).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexProgress {
    pub done: usize,
    pub total: usize,
    pub current: String,
}

/// Summary of one indexing run.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IndexReport {
    pub total_files: usize,
    /// Files added or updated in the index.
    pub added_or_updated: usize,
    /// Files whose content extraction was invoked.
    pub extracted: usize,
    pub unchanged: usize,
    pub removed: usize,
    pub errors: usize,
    pub cancelled: bool,
    /// The OCR pass hit its hard time limit (10 minutes by default).
    pub ocr_timed_out: bool,
    pub elapsed_ms: u128,
}

/// Current state of the index file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexStats {
    pub root: PathBuf,
    pub files: usize,
    pub with_content: usize,
    pub last_indexed_at: Option<i64>,
}

/// A file found by walking the indexed folder.
#[derive(Debug, Clone)]
struct ScannedFile {
    path: PathBuf,
    rel_path: String,
    name: String,
    ext: String,
    kind: FileType,
    size: u64,
    mtime: i64,
    ctime: Option<i64>,
}

struct ScanOutcome {
    files: Vec<ScannedFile>,
    errors: usize,
}

#[derive(Debug, Clone)]
struct ExistingRow {
    id: i64,
    name: String,
    ext: String,
    kind: String,
    size: u64,
    mtime: i64,
    content_state: String,
}

struct PendingUpdate {
    existing_id: Option<i64>,
    rel_path: String,
    name: String,
    ext: String,
    kind: String,
    size: i64,
    mtime: i64,
    ctime: Option<i64>,
    content_state: String,
    content_error: Option<String>,
    fts_content: String,
    fts_ocr: String,
    indexed_at: i64,
}

/// Handle to one folder's search index.
pub struct SearchIndex {
    conn: Connection,
    root: PathBuf,
    data_root: PathBuf,
    path: PathBuf,
    options: IndexOptions,
    has_options: bool,
}

impl SearchIndex {
    /// Opens (or creates) the index for `root` in `<data>/indexes/`.
    ///
    /// A corrupt index file is deleted and recreated empty; the next
    /// [`SearchIndex::reindex`] fills it again.
    pub fn open(data_paths: &DataPaths, root: &Path) -> Result<Self, CoreError> {
        let root = normalize_path(root);
        let path = search_index_path(data_paths, &root);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut last_error: Option<String> = None;
        for attempt in 0..2 {
            match open_and_init(&path) {
                Ok(conn) => {
                    let (options, has_options) = load_options(&conn)?;
                    let root_text = root.to_string_lossy().into_owned();
                    set_meta_if_changed(&conn, "root_path", &root_text).map_err(search_error)?;
                    return Ok(Self {
                        conn,
                        root,
                        data_root: normalize_path(&data_paths.root),
                        path,
                        options,
                        has_options,
                    });
                }
                Err(err) => {
                    last_error = Some(err.to_string());
                    if attempt == 0 && is_corruption_error(&err) {
                        remove_index_files(&path)?;
                        continue;
                    }
                    break;
                }
            }
        }
        Err(CoreError::Search(last_error.unwrap_or_else(|| {
            "failed to open the search index".to_owned()
        })))
    }

    /// Path of the SQLite index file.
    pub fn index_path(&self) -> &Path {
        &self.path
    }

    /// Normalized root folder of this index.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Options used for the last indexing run (loaded from meta on open).
    pub fn options(&self) -> IndexOptions {
        self.options.clone()
    }

    /// Read-only access to the underlying connection (tests / diagnostics).
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// Scans the root folder and updates the index incrementally.
    ///
    /// Unchanged files (same size, mtime, name and type) are not re-extracted.
    /// Files that disappeared from disk are removed after a complete scan.
    /// Cancellation is checked between files; batches written before the
    /// cancellation stay in the index, `last_indexed_at` is not updated.
    pub fn reindex<F>(
        &mut self,
        options: &IndexOptions,
        cancel: &AtomicBool,
        progress: F,
    ) -> Result<IndexReport, CoreError>
    where
        F: FnMut(IndexProgress),
    {
        self.reindex_impl(
            options,
            cancel,
            progress,
            Duration::from_secs(OCR_PASS_LIMIT_SECS),
        )
    }

    fn reindex_impl<F>(
        &mut self,
        options: &IndexOptions,
        cancel: &AtomicBool,
        mut progress: F,
        ocr_time_limit: Duration,
    ) -> Result<IndexReport, CoreError>
    where
        F: FnMut(IndexProgress),
    {
        let started = Instant::now();
        // Never index Sorter's own data directory (config, journal, indexes).
        let scan = scan_folder(&self.root, Some(&self.data_root))?;
        let scan_errors = scan.errors;
        let files = scan.files;
        let existing = load_existing(&self.conn)?;
        let max_file_size_bytes = options.max_file_size_bytes();
        let max_text_bytes = options.max_text_bytes();
        // Changing the text limit changes where already indexed files were
        // truncated, so their text must be extracted again.
        let reextract_for_text_limit =
            options.include_content && options.max_text_kb != self.options.max_text_kb;

        // A brand new index has no stored options yet: persist them before the
        // first batch so that an early cancellation (for example while turning
        // content indexing off) still reopens with the right mode.
        if !self.has_options {
            store_options(&self.conn, options)?;
            self.options = options.clone();
            self.has_options = true;
        }

        // Detect Tesseract once per run; OCR is only used for photos when
        // content indexing is enabled.
        let mut ocr_tool: Option<OcrTool> = None;
        let mut ocr_languages: Vec<String> = Vec::new();
        let mut ocr_unavailable: Option<String> = None;
        if options.include_content && options.ocr_enabled {
            match OcrTool::detect() {
                OcrAvailability::Available(tool) => {
                    let usable = tool.usable_languages(&options.ocr_languages);
                    if usable.is_empty() {
                        ocr_unavailable = Some(format!(
                            "no requested OCR languages available (requested: {}; available: {})",
                            options.ocr_languages,
                            if tool.languages().is_empty() {
                                "none".to_owned()
                            } else {
                                tool.languages().join(", ")
                            }
                        ));
                    } else {
                        ocr_languages = usable;
                        ocr_tool = Some(tool);
                    }
                }
                unavailable => {
                    ocr_unavailable = unavailable.unavailable_message();
                }
            }
        }
        let mut ocr_deadline: Option<Instant> = None;

        let mut report = IndexReport {
            total_files: files.len(),
            errors: scan_errors,
            ..IndexReport::default()
        };
        let mut seen: HashSet<String> = HashSet::with_capacity(files.len());
        let mut updates: Vec<PendingUpdate> = Vec::with_capacity(BATCH_SIZE);
        let total = files.len();

        for (position, file) in files.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                report.cancelled = true;
                break;
            }
            seen.insert(file.rel_path.clone());
            let row = existing.get(&file.rel_path);
            let action = decide_action(
                row,
                file,
                options,
                max_file_size_bytes,
                reextract_for_text_limit,
            );
            match action {
                UpdateAction::Unchanged => {
                    report.unchanged += 1;
                }
                UpdateAction::SetState(state) => {
                    updates.push(build_update(
                        row,
                        file,
                        state,
                        None,
                        String::new(),
                        String::new(),
                        unix_now(),
                    ));
                    report.added_or_updated += 1;
                }
                UpdateAction::Extract => {
                    let use_ocr = file.kind == FileType::Photo
                        && options.include_content
                        && options.ocr_enabled;
                    if use_ocr {
                        let deadline =
                            *ocr_deadline.get_or_insert_with(|| Instant::now() + ocr_time_limit);
                        if Instant::now() >= deadline {
                            report.cancelled = true;
                            report.ocr_timed_out = true;
                            break;
                        }
                        let outcome = match &ocr_tool {
                            Some(tool) => tool.recognize(
                                &file.path,
                                &ocr_languages,
                                max_text_bytes,
                                cancel,
                                Some(deadline),
                            ),
                            None => OcrOutcome::Failed(
                                ocr_unavailable
                                    .clone()
                                    .unwrap_or_else(|| "OCR is unavailable".to_owned()),
                            ),
                        };
                        match outcome {
                            OcrOutcome::Text(text) => {
                                report.extracted += 1;
                                updates.push(build_update(
                                    row,
                                    file,
                                    ContentState::OcrOk,
                                    None,
                                    String::new(),
                                    text,
                                    unix_now(),
                                ));
                                report.added_or_updated += 1;
                            }
                            OcrOutcome::Empty => {
                                report.extracted += 1;
                                updates.push(build_update(
                                    row,
                                    file,
                                    ContentState::OcrEmpty,
                                    None,
                                    String::new(),
                                    String::new(),
                                    unix_now(),
                                ));
                                report.added_or_updated += 1;
                            }
                            OcrOutcome::Failed(message) => {
                                report.extracted += 1;
                                report.errors += 1;
                                updates.push(build_update(
                                    row,
                                    file,
                                    ContentState::OcrError,
                                    Some(message),
                                    String::new(),
                                    String::new(),
                                    unix_now(),
                                ));
                                report.added_or_updated += 1;
                            }
                            OcrOutcome::Cancelled => {
                                report.cancelled = true;
                                break;
                            }
                            OcrOutcome::TimedOut => {
                                report.cancelled = true;
                                report.ocr_timed_out = true;
                                break;
                            }
                        }
                    } else {
                        let extracted = extract_text(
                            &file.path,
                            file.kind,
                            file.size,
                            max_file_size_bytes,
                            max_text_bytes,
                        );
                        report.extracted += 1;
                        if extracted.state == ContentState::Error {
                            report.errors += 1;
                        }
                        let text = extracted.text.unwrap_or_default();
                        updates.push(build_update(
                            row,
                            file,
                            extracted.state,
                            extracted.error,
                            text,
                            String::new(),
                            unix_now(),
                        ));
                        report.added_or_updated += 1;
                    }
                }
            }
            if updates.len() >= BATCH_SIZE {
                apply_updates(&mut self.conn, &mut updates)?;
            }
            progress(IndexProgress {
                done: position + 1,
                total,
                current: file.rel_path.clone(),
            });
        }
        apply_updates(&mut self.conn, &mut updates)?;

        // Missing rows may only be removed after a complete scan: a
        // cancellation, unreadable directories and an OCR timeout all make
        // the seen set partial.
        let complete = !report.cancelled && scan_errors == 0;
        if complete {
            let missing: Vec<&ExistingRow> = existing
                .iter()
                .filter(|(rel_path, _)| !seen.contains(*rel_path))
                .map(|(_, row)| row)
                .collect();
            remove_rows(&mut self.conn, &missing)?;
            report.removed = missing.len();
            // Keep the previous options on an incomplete run so that a retry
            // still detects changed limits and finishes re-extraction.
            store_options(&self.conn, options)?;
            self.options = options.clone();
            set_meta(&self.conn, "last_indexed_at", &unix_now().to_string())
                .map_err(search_error)?;
        }

        report.elapsed_ms = started.elapsed().as_millis();
        Ok(report)
    }

    /// Runs a search against this index.
    pub fn search(
        &self,
        query: &SearchQuery,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(SearchProgress),
    ) -> Result<SearchResults, CoreError> {
        execute_search(
            &self.conn,
            &self.root,
            &self.options,
            query,
            cancel,
            progress,
        )
    }

    /// Returns current index statistics.
    pub fn stats(&self) -> Result<IndexStats, CoreError> {
        let files: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM files", [], |row| row.get(0))
            .map_err(search_error)?;
        let with_content: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM files WHERE content_state IN ('ok', 'ocr_ok')",
                [],
                |row| row.get(0),
            )
            .map_err(search_error)?;
        let last_indexed_at = get_meta(&self.conn, "last_indexed_at")
            .map_err(search_error)?
            .and_then(|value| value.parse::<i64>().ok());
        Ok(IndexStats {
            root: self.root.clone(),
            files: files.max(0) as usize,
            with_content: with_content.max(0) as usize,
            last_indexed_at,
        })
    }

    /// Updates the stored paths after files were moved (for example by the
    /// sorter). Content and metadata are kept, so moved files are not
    /// re-extracted. Moves whose target already exists are skipped.
    pub fn remap_relocated(&mut self, moves: &[(String, String)]) -> Result<usize, CoreError> {
        let overrides = BTreeMap::new();
        let tx = self.conn.transaction().map_err(search_error)?;
        let mut updated = 0usize;
        for (old_rel, new_rel) in moves {
            let old_rel = normalize_rel_path(old_rel);
            let new_rel = normalize_rel_path(new_rel);
            if old_rel == new_rel || !is_safe_rel_path(&old_rel) || !is_safe_rel_path(&new_rel) {
                continue;
            }
            let exists: Option<i64> = tx
                .query_row(
                    "SELECT id FROM files WHERE rel_path = ?1",
                    params![old_rel],
                    |row| row.get(0),
                )
                .optional()
                .map_err(search_error)?;
            let Some(id) = exists else { continue };
            let target_exists: Option<i64> = tx
                .query_row(
                    "SELECT id FROM files WHERE rel_path = ?1",
                    params![new_rel],
                    |row| row.get(0),
                )
                .optional()
                .map_err(search_error)?;
            if target_exists.is_some() {
                continue;
            }
            let name = new_rel
                .rsplit('/')
                .next()
                .unwrap_or(new_rel.as_str())
                .to_owned();
            let ext = extension_of(Path::new(&name));
            let kind = classify_name(&name, &overrides).id();
            tx.execute(
                "UPDATE files SET rel_path = ?1, name = ?2, ext = ?3, kind = ?4 WHERE id = ?5",
                params![new_rel, name, ext, kind, id],
            )
            .map_err(search_error)?;
            tx.execute(
                "UPDATE files_fts SET name = ?1 WHERE rowid = ?2",
                params![name, id],
            )
            .map_err(search_error)?;
            updated += 1;
        }
        tx.commit().map_err(search_error)?;
        Ok(updated)
    }

    /// Deletes the index rows (the SQLite file stays; it is reused).
    pub fn clear(&mut self) -> Result<(), CoreError> {
        self.conn
            .execute_batch(
                "BEGIN; DELETE FROM files_fts; DELETE FROM files; DELETE FROM meta WHERE key = 'last_indexed_at'; COMMIT;",
            )
            .map_err(search_error)?;
        Ok(())
    }
}

enum UpdateAction {
    Unchanged,
    SetState(ContentState),
    Extract,
}

fn decide_action(
    row: Option<&ExistingRow>,
    file: &ScannedFile,
    options: &IndexOptions,
    max_file_size_bytes: u64,
    reextract_for_text_limit: bool,
) -> UpdateAction {
    let Some(row) = row else {
        return if options.include_content {
            UpdateAction::Extract
        } else {
            UpdateAction::SetState(ContentState::Disabled)
        };
    };
    let same_meta = row.size == file.size
        && row.mtime == file.mtime
        && row.name == file.name
        && row.ext == file.ext
        && row.kind == file.kind.id();

    if !options.include_content {
        if same_meta && row.content_state == ContentState::Disabled.as_str() {
            return UpdateAction::Unchanged;
        }
        return UpdateAction::SetState(ContentState::Disabled);
    }

    if file.kind == FileType::Photo {
        return decide_photo_action(
            row,
            same_meta,
            file,
            options,
            max_file_size_bytes,
            reextract_for_text_limit,
        );
    }

    if !same_meta {
        return UpdateAction::Extract;
    }
    match ContentState::parse(&row.content_state) {
        Some(ContentState::Disabled) => UpdateAction::Extract,
        Some(ContentState::TooBig) if file.size <= max_file_size_bytes => UpdateAction::Extract,
        Some(ContentState::Ok) if file.size > max_file_size_bytes => {
            UpdateAction::SetState(ContentState::TooBig)
        }
        Some(ContentState::Ok) if reextract_for_text_limit => UpdateAction::Extract,
        _ => UpdateAction::Unchanged,
    }
}

fn decide_photo_action(
    row: &ExistingRow,
    same_meta: bool,
    file: &ScannedFile,
    options: &IndexOptions,
    max_file_size_bytes: u64,
    reextract_for_text_limit: bool,
) -> UpdateAction {
    if !options.ocr_enabled {
        // With OCR disabled photos carry no indexed text; clear OCR from
        // earlier runs so that old recognized text is no longer searchable.
        return if same_meta && row.content_state == ContentState::Skipped.as_str() {
            UpdateAction::Unchanged
        } else {
            UpdateAction::SetState(ContentState::Skipped)
        };
    }
    if file.size > max_file_size_bytes {
        return if same_meta && row.content_state == ContentState::TooBig.as_str() {
            UpdateAction::Unchanged
        } else {
            UpdateAction::SetState(ContentState::TooBig)
        };
    }
    if !same_meta {
        return UpdateAction::Extract;
    }
    match ContentState::parse(&row.content_state) {
        Some(ContentState::OcrOk) | Some(ContentState::OcrEmpty) if !reextract_for_text_limit => {
            UpdateAction::Unchanged
        }
        // OcrError is retried on the next update (for example after fixing
        // Tesseract or a transient failure); any other state means OCR has
        // not run for this photo yet.
        _ => UpdateAction::Extract,
    }
}

fn build_update(
    row: Option<&ExistingRow>,
    file: &ScannedFile,
    state: ContentState,
    error: Option<String>,
    fts_content: String,
    fts_ocr: String,
    indexed_at: i64,
) -> PendingUpdate {
    PendingUpdate {
        existing_id: row.map(|row| row.id),
        rel_path: file.rel_path.clone(),
        name: file.name.clone(),
        ext: file.ext.clone(),
        kind: file.kind.id().to_owned(),
        size: file.size.min(i64::MAX as u64) as i64,
        mtime: file.mtime,
        ctime: file.ctime,
        content_state: state.as_str().to_owned(),
        content_error: error,
        fts_content,
        fts_ocr,
        indexed_at,
    }
}

fn apply_updates(conn: &mut Connection, updates: &mut Vec<PendingUpdate>) -> Result<(), CoreError> {
    if updates.is_empty() {
        return Ok(());
    }
    let tx = conn.transaction().map_err(search_error)?;
    for update in updates.drain(..) {
        let id = match update.existing_id {
            Some(id) => {
                tx.execute(
                    "UPDATE files SET name = ?1, ext = ?2, kind = ?3, size = ?4, mtime = ?5, \
                     ctime = ?6, content_state = ?7, content_error = ?8, indexed_at = ?9 \
                     WHERE id = ?10",
                    params![
                        update.name,
                        update.ext,
                        update.kind,
                        update.size,
                        update.mtime,
                        update.ctime,
                        update.content_state,
                        update.content_error,
                        update.indexed_at,
                        id,
                    ],
                )
                .map_err(search_error)?;
                tx.execute("DELETE FROM files_fts WHERE rowid = ?1", params![id])
                    .map_err(search_error)?;
                id
            }
            None => {
                tx.execute(
                    "INSERT INTO files (rel_path, name, ext, kind, size, mtime, ctime, \
                     content_state, content_error, indexed_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![
                        update.rel_path,
                        update.name,
                        update.ext,
                        update.kind,
                        update.size,
                        update.mtime,
                        update.ctime,
                        update.content_state,
                        update.content_error,
                        update.indexed_at,
                    ],
                )
                .map_err(search_error)?;
                tx.last_insert_rowid()
            }
        };
        tx.execute(
            "INSERT INTO files_fts (rowid, name, content, ocr_text) VALUES (?1, ?2, ?3, ?4)",
            params![id, update.name, update.fts_content, update.fts_ocr],
        )
        .map_err(search_error)?;
    }
    tx.commit().map_err(search_error)
}

fn remove_rows(conn: &mut Connection, rows: &[&ExistingRow]) -> Result<(), CoreError> {
    if rows.is_empty() {
        return Ok(());
    }
    let tx = conn.transaction().map_err(search_error)?;
    for row in rows {
        tx.execute("DELETE FROM files_fts WHERE rowid = ?1", params![row.id])
            .map_err(search_error)?;
        tx.execute("DELETE FROM files WHERE id = ?1", params![row.id])
            .map_err(search_error)?;
    }
    tx.commit().map_err(search_error)
}

fn load_existing(conn: &Connection) -> Result<HashMap<String, ExistingRow>, CoreError> {
    let mut stmt = conn
        .prepare("SELECT id, rel_path, name, ext, kind, size, mtime, content_state FROM files")
        .map_err(search_error)?;
    let rows = stmt
        .query_map([], |row| {
            let id: i64 = row.get(0)?;
            let rel_path: String = row.get(1)?;
            let name: String = row.get(2)?;
            let ext: String = row.get(3)?;
            let kind: String = row.get(4)?;
            let size: i64 = row.get(5)?;
            let mtime: i64 = row.get(6)?;
            let content_state: String = row.get(7)?;
            Ok((
                rel_path,
                ExistingRow {
                    id,
                    name,
                    ext,
                    kind,
                    size: size.max(0) as u64,
                    mtime,
                    content_state,
                },
            ))
        })
        .map_err(search_error)?;
    let mut map = HashMap::new();
    for row in rows {
        let (rel_path, existing) = row.map_err(search_error)?;
        map.insert(rel_path, existing);
    }
    Ok(map)
}

/// Walks `root` recursively (without symlinks, hidden and system files, and
/// skipping `skip` and everything below it).
fn scan_folder(root: &Path, skip: Option<&Path>) -> Result<ScanOutcome, CoreError> {
    let overrides = BTreeMap::new();
    let mut files = Vec::new();
    let mut errors = 0usize;
    let mut stack: Vec<(PathBuf, String)> = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if prefix.is_empty() => return Err(CoreError::Io(err)),
            Err(_) => {
                errors += 1;
                continue;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    errors += 1;
                    continue;
                }
            };
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(_) => {
                    errors += 1;
                    continue;
                }
            };
            if file_type.is_symlink() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            if let Some(skip) = skip {
                if is_same_or_child(&path, skip) {
                    continue;
                }
            }
            let rel_path = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if file_type.is_dir() {
                let meta = match entry.metadata() {
                    Ok(meta) => meta,
                    Err(_) => {
                        errors += 1;
                        continue;
                    }
                };
                if hidden_or_system(&name, &meta) {
                    continue;
                }
                stack.push((path, rel_path));
            } else if file_type.is_file() {
                let meta = match entry.metadata() {
                    Ok(meta) => meta,
                    Err(_) => {
                        errors += 1;
                        continue;
                    }
                };
                if hidden_or_system(&name, &meta) {
                    continue;
                }
                let ext = extension_of(&path);
                let kind = classify_name(&name, &overrides);
                files.push(ScannedFile {
                    path,
                    rel_path,
                    name,
                    ext,
                    kind,
                    size: meta.len(),
                    mtime: unix_secs(meta.modified()).unwrap_or(0),
                    ctime: unix_secs(meta.created()),
                });
            }
        }
    }
    files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(ScanOutcome { files, errors })
}

/// Case-aware same-or-descendant check used to skip Sorter's data directory.
fn is_same_or_child(path: &Path, base: &Path) -> bool {
    if is_case_insensitive_fs() {
        let path = path.to_string_lossy().replace('\\', "/").to_lowercase();
        let base = base.to_string_lossy().replace('\\', "/").to_lowercase();
        let base = base.trim_end_matches('/');
        path == base
            || path
                .strip_prefix(base)
                .is_some_and(|rest| rest.starts_with('/'))
    } else {
        path == base || path.starts_with(base)
    }
}

fn hidden_or_system(name: &str, meta: &fs::Metadata) -> bool {
    let lower = name.to_lowercase();
    if matches!(
        lower.as_str(),
        "thumbs.db" | "desktop.ini" | "$recycle.bin" | "system volume information"
    ) {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let attrs = meta.file_attributes();
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
        if attrs & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) != 0 {
            return true;
        }
    }
    #[cfg(unix)]
    {
        let _ = meta;
        if name.starts_with('.') {
            return true;
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = meta;
    }
    false
}

fn unix_secs(time: std::io::Result<SystemTime>) -> Option<i64> {
    time.ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64)
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn normalize_rel_path(rel: &str) -> String {
    rel.replace('\\', "/")
}

/// True when `rel` consists only of normal path segments (no `..`, root or
/// drive prefixes), so joining it to the index root cannot escape it.
fn is_safe_rel_path(rel: &str) -> bool {
    !rel.is_empty()
        && rel.split('/').all(|part| {
            if part.is_empty() || part == "." || part == ".." || part.contains('\\') {
                return false;
            }
            let mut components = Path::new(part).components();
            matches!(components.next(), Some(std::path::Component::Normal(_)))
                && components.next().is_none()
        })
}

fn search_error(err: impl std::fmt::Display) -> CoreError {
    CoreError::Search(err.to_string())
}

/// Path of the SQLite index for `root`: `<data>/indexes/<sha256(path_key)>.sqlite`.
pub fn search_index_path(data_paths: &DataPaths, root: &Path) -> PathBuf {
    let key = path_key(root);
    let digest = Sha256::digest(key.as_bytes());
    let mut hash = String::with_capacity(16);
    for byte in &digest[..8] {
        hash.push_str(&format!("{byte:02x}"));
    }
    data_paths.indexes_dir().join(format!("{hash}.sqlite"))
}

/// Removes the index file (and SQLite sidecar files) for `root`.
pub fn delete_index(data_paths: &DataPaths, root: &Path) -> Result<(), CoreError> {
    let path = search_index_path(data_paths, root);
    remove_index_files(&path)
}

fn remove_index_files(path: &Path) -> Result<(), CoreError> {
    for suffix in ["", "-wal", "-shm"] {
        let file = if suffix.is_empty() {
            path.to_path_buf()
        } else {
            PathBuf::from(format!("{}{suffix}", path.display()))
        };
        match fs::remove_file(&file) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(CoreError::Io(err)),
        }
    }
    Ok(())
}

fn open_and_init(path: &Path) -> Result<Connection, rusqlite::Error> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    let _mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    conn.execute_batch("PRAGMA synchronous = NORMAL;")?;
    init_schema(&conn)?;
    Ok(conn)
}

fn init_schema(conn: &Connection) -> Result<(), rusqlite::Error> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
    )?;
    let schema = get_meta(conn, "schema_version")?;
    let indexer = get_meta(conn, "indexer_version")?;
    let fresh = schema.is_none() && indexer.is_none();
    let mismatch = match (schema.as_deref(), indexer.as_deref()) {
        (Some(schema), Some(indexer)) => {
            schema != SEARCH_SCHEMA_VERSION || indexer != SEARCH_INDEXER_VERSION
        }
        _ => !fresh,
    };
    if mismatch {
        conn.execute_batch(
            "DROP TABLE IF EXISTS files_fts;
             DROP TABLE IF EXISTS files;
             DELETE FROM meta;",
        )?;
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS files (
            id INTEGER PRIMARY KEY,
            rel_path TEXT NOT NULL UNIQUE,
            name TEXT NOT NULL,
            ext TEXT NOT NULL,
            kind TEXT NOT NULL,
            size INTEGER NOT NULL,
            mtime INTEGER NOT NULL,
            ctime INTEGER,
            content_state TEXT NOT NULL,
            content_error TEXT,
            indexed_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_files_kind ON files(kind);
        CREATE INDEX IF NOT EXISTS idx_files_ext ON files(ext);
        CREATE INDEX IF NOT EXISTS idx_files_mtime ON files(mtime);
        CREATE INDEX IF NOT EXISTS idx_files_size ON files(size);
        CREATE VIRTUAL TABLE IF NOT EXISTS files_fts USING fts5(
            name, content, ocr_text,
            tokenize = 'unicode61 remove_diacritics 2'
        );",
    )?;
    set_meta_if_changed(conn, "schema_version", SEARCH_SCHEMA_VERSION)?;
    set_meta_if_changed(conn, "indexer_version", SEARCH_INDEXER_VERSION)?;
    Ok(())
}

fn get_meta(conn: &Connection, key: &str) -> Result<Option<String>, rusqlite::Error> {
    conn.query_row(
        "SELECT value FROM meta WHERE key = ?1",
        params![key],
        |row| row.get(0),
    )
    .optional()
}

fn set_meta(conn: &Connection, key: &str, value: &str) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

/// Writes metadata only when the value changed, so opening an existing index
/// for stats or search does not take a write lock or touch the file.
fn set_meta_if_changed(conn: &Connection, key: &str, value: &str) -> Result<(), rusqlite::Error> {
    if get_meta(conn, key)?.as_deref() == Some(value) {
        return Ok(());
    }
    set_meta(conn, key, value)
}

fn load_options(conn: &Connection) -> Result<(IndexOptions, bool), CoreError> {
    let mut options = IndexOptions::default();
    let mut has_options = false;
    if let Some(value) = get_meta(conn, "include_content").map_err(search_error)? {
        options.include_content = value != "0";
        has_options = true;
    }
    if let Some(value) = get_meta(conn, "max_file_size_mb").map_err(search_error)? {
        if let Ok(parsed) = value.parse::<u64>() {
            options.max_file_size_mb = parsed;
        }
    }
    if let Some(value) = get_meta(conn, "max_text_kb").map_err(search_error)? {
        if let Ok(parsed) = value.parse::<usize>() {
            options.max_text_kb = parsed;
        }
    }
    if let Some(value) = get_meta(conn, "ocr_enabled").map_err(search_error)? {
        options.ocr_enabled = value != "0";
    }
    if let Some(value) = get_meta(conn, "ocr_languages").map_err(search_error)? {
        if !value.trim().is_empty() {
            options.ocr_languages = value;
        }
    }
    Ok((options, has_options))
}

fn store_options(conn: &Connection, options: &IndexOptions) -> Result<(), CoreError> {
    set_meta(
        conn,
        "include_content",
        if options.include_content { "1" } else { "0" },
    )
    .map_err(search_error)?;
    set_meta(
        conn,
        "max_file_size_mb",
        &options.max_file_size_mb.to_string(),
    )
    .map_err(search_error)?;
    set_meta(conn, "max_text_kb", &options.max_text_kb.to_string()).map_err(search_error)?;
    set_meta(
        conn,
        "ocr_enabled",
        if options.ocr_enabled { "1" } else { "0" },
    )
    .map_err(search_error)?;
    set_meta(conn, "ocr_languages", &options.ocr_languages).map_err(search_error)?;
    Ok(())
}

fn is_corruption_error(err: &rusqlite::Error) -> bool {
    match err {
        rusqlite::Error::SqliteFailure(code, message) => {
            code.code == ErrorCode::DatabaseCorrupt
                || code.code == ErrorCode::NotADatabase
                || message.as_deref().is_some_and(|text| {
                    let lower = text.to_lowercase();
                    lower.contains("not a database") || lower.contains("malformed")
                })
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    #![allow(deprecated)]

    use super::*;
    use crate::search::query::{SearchMode, SearchQuery};
    use std::time::UNIX_EPOCH;

    fn write_file(path: &Path, bytes: &[u8], mtime_secs: u64) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        fs::write(path, bytes).expect("write");
        filetime::set_file_mtime(
            path,
            filetime::FileTime::from_system_time(UNIX_EPOCH + Duration::from_secs(mtime_secs)),
        )
        .expect("set mtime");
    }

    fn open(data: &DataPaths, root: &Path) -> SearchIndex {
        SearchIndex::open(data, root).expect("open index")
    }

    fn search_names(index: &SearchIndex, text: &str, mode: SearchMode) -> Vec<String> {
        let mut query = SearchQuery::new(text);
        query.mode = mode;
        let mut progress = |_| {};
        index
            .search(&query, &AtomicBool::new(false), &mut progress)
            .expect("search")
            .hits
            .into_iter()
            .map(|hit| hit.rel_path)
            .collect()
    }

    #[test]
    fn reindex_is_incremental_and_removes_deleted_files() {
        let base = tempfile::tempdir().expect("tempdir");
        let data = DataPaths::at(base.path().join("data"));
        let root = base.path().join("Downloads");
        fs::create_dir_all(&root).expect("mkdir");
        write_file(
            &root.join("2024/01/15/Документы/a.txt"),
            b"alpha text",
            1_700_000_000,
        );
        write_file(
            &root.join("2024/01/15/Документы/b.md"),
            b"beta text",
            1_700_000_100,
        );
        write_file(&root.join("Thumbs.db"), b"system", 1_700_000_200);
        write_file(&root.join("desktop.ini"), b"system", 1_700_000_200);

        let mut index = open(&data, &root);
        let first = index
            .reindex(&IndexOptions::default(), &AtomicBool::new(false), |_| {})
            .expect("first reindex");
        assert_eq!(first.total_files, 2, "hidden/system files must be skipped");
        assert_eq!(first.added_or_updated, 2);
        assert_eq!(first.extracted, 2);
        assert_eq!(first.unchanged, 0);
        assert_eq!(first.removed, 0);
        assert_eq!(first.errors, 0);
        assert!(!first.cancelled);

        let second = index
            .reindex(&IndexOptions::default(), &AtomicBool::new(false), |_| {})
            .expect("second reindex");
        assert_eq!(second.total_files, 2);
        assert_eq!(second.added_or_updated, 0);
        assert_eq!(second.extracted, 0);
        assert_eq!(second.unchanged, 2);
        assert_eq!(second.removed, 0);

        // Change one file: only it is re-extracted.
        write_file(
            &root.join("2024/01/15/Документы/a.txt"),
            b"gamma updated text",
            1_700_000_500,
        );
        let third = index
            .reindex(&IndexOptions::default(), &AtomicBool::new(false), |_| {})
            .expect("third reindex");
        assert_eq!(third.added_or_updated, 1);
        assert_eq!(third.extracted, 1);
        assert_eq!(third.unchanged, 1);
        assert_eq!(
            search_names(&index, "gamma", SearchMode::Content),
            vec!["2024/01/15/Документы/a.txt"]
        );
        assert!(search_names(&index, "alpha", SearchMode::Content).is_empty());

        // Delete one file: it disappears from the index after a complete scan.
        fs::remove_file(root.join("2024/01/15/Документы/b.md")).expect("remove");
        let fourth = index
            .reindex(&IndexOptions::default(), &AtomicBool::new(false), |_| {})
            .expect("fourth reindex");
        assert_eq!(fourth.removed, 1);
        assert_eq!(fourth.total_files, 1);
        let stats = index.stats().expect("stats");
        assert_eq!(stats.files, 1);
        assert_eq!(stats.with_content, 1);
        assert!(search_names(&index, "beta", SearchMode::Content).is_empty());
    }

    #[test]
    fn include_content_toggle_and_size_limit_are_applied() {
        let base = tempfile::tempdir().expect("tempdir");
        let data = DataPaths::at(base.path().join("data"));
        let root = base.path().join("Downloads");
        fs::create_dir_all(&root).expect("mkdir");
        write_file(
            &root.join("small.txt"),
            b"needle in a small file",
            1_700_000_000,
        );
        // 1 MiB + 1 byte archive: too big for a 1 MB limit.
        let mut big = vec![b'x'; 1024 * 1024 + 1];
        big[..7].copy_from_slice(b"needle ");
        write_file(&root.join("big.txt"), &big, 1_700_000_001);

        let options = IndexOptions {
            include_content: true,
            max_file_size_mb: 1,
            max_text_kb: 256,
            ..IndexOptions::default()
        };
        let mut index = open(&data, &root);
        let report = index
            .reindex(&options, &AtomicBool::new(false), |_| {})
            .expect("reindex");
        assert_eq!(report.total_files, 2);
        assert_eq!(report.errors, 0);
        assert_eq!(index.options(), options);
        let states = state_of(&index, "big.txt");
        assert_eq!(states, "too_big");
        assert_eq!(state_of(&index, "small.txt"), "ok");
        assert_eq!(
            search_names(&index, "needle", SearchMode::Content),
            vec!["small.txt"]
        );

        // Content indexing disabled: content is cleared, names still searchable.
        let disabled = IndexOptions {
            include_content: false,
            ..options.clone()
        };
        let report = index
            .reindex(&disabled, &AtomicBool::new(false), |_| {})
            .expect("reindex disabled");
        assert_eq!(report.extracted, 0);
        assert!(report.unchanged == 0);
        assert_eq!(state_of(&index, "small.txt"), "disabled");
        assert_eq!(state_of(&index, "big.txt"), "disabled");
        assert!(search_names(&index, "needle", SearchMode::Content).is_empty());
        assert_eq!(
            search_names(&index, "small", SearchMode::Name),
            vec!["small.txt"]
        );
        assert_eq!(index.stats().expect("stats").with_content, 0);

        // Re-enabling content re-extracts the files.
        let report = index
            .reindex(&options, &AtomicBool::new(false), |_| {})
            .expect("reindex re-enabled");
        assert_eq!(report.extracted, 2);
        assert_eq!(state_of(&index, "small.txt"), "ok");
        assert_eq!(state_of(&index, "big.txt"), "too_big");

        // Raising the limit extracts the big file without re-extracting small.
        let raised = IndexOptions {
            max_file_size_mb: 2,
            ..options.clone()
        };
        let report = index
            .reindex(&raised, &AtomicBool::new(false), |_| {})
            .expect("reindex raised limit");
        assert_eq!(report.extracted, 1);
        assert_eq!(report.unchanged, 1);
        assert_eq!(state_of(&index, "big.txt"), "ok");
        assert_eq!(search_names(&index, "needle", SearchMode::Content).len(), 2);

        // Options are persisted in meta and loaded on reopen.
        drop(index);
        let reopened = open(&data, &root);
        assert_eq!(reopened.options(), raised);
    }

    fn state_of(index: &SearchIndex, name: &str) -> String {
        index
            .connection()
            .query_row(
                "SELECT content_state FROM files WHERE name = ?1",
                params![name],
                |row| row.get(0),
            )
            .expect("content_state")
    }

    #[test]
    fn cancelled_reindex_keeps_existing_rows_and_last_indexed_at() {
        let base = tempfile::tempdir().expect("tempdir");
        let data = DataPaths::at(base.path().join("data"));
        let root = base.path().join("Downloads");
        fs::create_dir_all(&root).expect("mkdir");
        write_file(&root.join("a.txt"), b"a", 1_700_000_000);
        write_file(&root.join("b.txt"), b"b", 1_700_000_000);
        write_file(&root.join("c.txt"), b"c", 1_700_000_000);
        let mut index = open(&data, &root);
        index
            .reindex(&IndexOptions::default(), &AtomicBool::new(false), |_| {})
            .expect("initial reindex");
        let first_indexed = index.stats().expect("stats").last_indexed_at;
        assert!(first_indexed.is_some());

        // One old file disappears, new files appear, and the run is cancelled
        // after the first processed file.
        fs::remove_file(root.join("a.txt")).expect("remove");
        for i in 0..120 {
            write_file(
                &root.join(format!("new-{i:03}.txt")),
                b"new file content",
                1_700_001_000 + i,
            );
        }
        let cancel = AtomicBool::new(false);
        let report = index
            .reindex(&IndexOptions::default(), &cancel, |progress| {
                // b.txt and c.txt are unchanged; new-000.txt is extracted.
                if progress.done == 3 {
                    cancel.store(true, Ordering::Relaxed);
                }
            })
            .expect("cancelled reindex");
        assert!(report.cancelled);
        assert_eq!(report.removed, 0);
        assert!(report.added_or_updated >= 1);
        let stats = index.stats().expect("stats");
        // The disappeared a.txt row must not be removed by a partial scan.
        assert!(stats.files >= 3);
        assert_eq!(
            state_of(&index, "a.txt"),
            "ok",
            "missing file row must stay after cancellation"
        );
        assert_eq!(
            stats.last_indexed_at, first_indexed,
            "last_indexed_at must not change on a cancelled run"
        );

        // A complete scan removes the file that is really gone.
        let report = index
            .reindex(&IndexOptions::default(), &AtomicBool::new(false), |_| {})
            .expect("complete reindex");
        assert_eq!(report.removed, 1);
        assert_eq!(report.unchanged, 3); // b.txt, c.txt and new-000.txt
        assert!(index.stats().expect("stats").last_indexed_at.is_some());
    }

    #[test]
    fn corrupt_index_file_is_recreated_on_open() {
        let base = tempfile::tempdir().expect("tempdir");
        let data = DataPaths::at(base.path().join("data"));
        let root = base.path().join("Downloads");
        fs::create_dir_all(&root).expect("mkdir");
        write_file(&root.join("a.txt"), b"alpha", 1_700_000_000);
        let mut index = open(&data, &root);
        index
            .reindex(&IndexOptions::default(), &AtomicBool::new(false), |_| {})
            .expect("reindex");
        let path = index.index_path().to_path_buf();
        drop(index);
        fs::write(&path, b"this is definitely not a sqlite database").expect("corrupt");

        let mut recovered = open(&data, &root);
        assert_eq!(recovered.stats().expect("stats").files, 0);
        assert!(recovered.stats().expect("stats").last_indexed_at.is_none());
        let report = recovered
            .reindex(&IndexOptions::default(), &AtomicBool::new(false), |_| {})
            .expect("reindex after recovery");
        assert_eq!(report.added_or_updated, 1);
        assert_eq!(recovered.stats().expect("stats").files, 1);
    }

    #[test]
    fn indexer_version_mismatch_recreates_the_index() {
        let base = tempfile::tempdir().expect("tempdir");
        let data = DataPaths::at(base.path().join("data"));
        let root = base.path().join("Downloads");
        fs::create_dir_all(&root).expect("mkdir");
        write_file(&root.join("a.txt"), b"alpha", 1_700_000_000);
        let mut index = open(&data, &root);
        index
            .reindex(&IndexOptions::default(), &AtomicBool::new(false), |_| {})
            .expect("reindex");
        let path = index.index_path().to_path_buf();
        drop(index);
        {
            let conn = Connection::open(&path).expect("raw open");
            conn.execute(
                "UPDATE meta SET value = 'old-version' WHERE key = 'indexer_version'",
                [],
            )
            .expect("update version");
        }
        let reopened = open(&data, &root);
        assert_eq!(reopened.stats().expect("stats").files, 0);
        assert_eq!(
            get_meta(reopened.connection(), "indexer_version")
                .expect("meta")
                .as_deref(),
            Some(SEARCH_INDEXER_VERSION)
        );
    }

    #[test]
    fn remap_relocated_updates_paths_and_keeps_content() {
        let base = tempfile::tempdir().expect("tempdir");
        let data = DataPaths::at(base.path().join("data"));
        let root = base.path().join("Downloads");
        fs::create_dir_all(&root).expect("mkdir");
        write_file(
            &root.join("inbox/report.txt"),
            b"relocated content",
            1_700_000_000,
        );
        write_file(
            &root.join("inbox/other.txt"),
            b"other content",
            1_700_000_000,
        );
        let mut index = open(&data, &root);
        index
            .reindex(&IndexOptions::default(), &AtomicBool::new(false), |_| {})
            .expect("reindex");
        let moved = index
            .remap_relocated(&[(
                "inbox/report.txt".to_owned(),
                "2024/01/15/Документы/report.txt".to_owned(),
            )])
            .expect("remap");
        assert_eq!(moved, 1);
        let stats = index.stats().expect("stats");
        assert_eq!(stats.files, 2);
        assert_eq!(stats.with_content, 2);
        let hits = search_names(&index, "relocated", SearchMode::Content);
        assert_eq!(hits, vec!["2024/01/15/Документы/report.txt"]);
        let mut query = SearchQuery::new("report");
        query.mode = SearchMode::Name;
        let mut progress = |_| {};
        let results = index
            .search(&query, &AtomicBool::new(false), &mut progress)
            .expect("search");
        assert!(results.hits[0]
            .path
            .ends_with("2024/01/15/Документы/report.txt"));

        // A move onto an existing indexed path is skipped.
        let moved = index
            .remap_relocated(&[(
                "inbox/other.txt".to_owned(),
                "2024/01/15/Документы/report.txt".to_owned(),
            )])
            .expect("remap conflict");
        assert_eq!(moved, 0);
    }

    #[test]
    fn progress_reports_each_file_and_meta_contains_root() {
        let base = tempfile::tempdir().expect("tempdir");
        let data = DataPaths::at(base.path().join("data"));
        let root = base.path().join("Downloads");
        fs::create_dir_all(&root).expect("mkdir");
        write_file(&root.join("a.txt"), b"a", 1_700_000_000);
        write_file(&root.join("sub/b.txt"), b"b", 1_700_000_000);
        let mut index = open(&data, &root);
        let mut progress = Vec::new();
        index
            .reindex(&IndexOptions::default(), &AtomicBool::new(false), |p| {
                progress.push(p)
            })
            .expect("reindex");
        assert_eq!(progress.len(), 2);
        assert_eq!(progress[0].done, 1);
        assert_eq!(progress[1].done, 2);
        assert_eq!(progress[1].total, 2);
        assert_eq!(progress[1].current, "sub/b.txt");
        assert_eq!(
            get_meta(index.connection(), "root_path")
                .expect("meta")
                .as_deref(),
            Some(index.root().to_string_lossy().as_ref())
        );
        assert!(index.index_path().exists());
        assert!(search_names(&index, "a", SearchMode::Name).contains(&"a.txt".to_owned()));
    }

    #[test]
    fn text_limit_change_reextracts_and_cancelled_run_keeps_previous_options() {
        let base = tempfile::tempdir().expect("tempdir");
        let data = DataPaths::at(base.path().join("data"));
        let root = base.path().join("Downloads");
        fs::create_dir_all(&root).expect("mkdir");
        let mut long = vec![b'a'; 1500];
        long.extend_from_slice(b" tailneedle");
        write_file(&root.join("long.txt"), &long, 1_700_000_000);
        write_file(&root.join("short.txt"), b"short text", 1_700_000_001);

        let mut index = open(&data, &root);
        let small = IndexOptions {
            include_content: true,
            max_file_size_mb: 20,
            max_text_kb: 1,
            ..IndexOptions::default()
        };
        let first = index
            .reindex(&small, &AtomicBool::new(false), |_| {})
            .expect("first reindex");
        assert_eq!(first.total_files, 2);
        assert_eq!(first.extracted, 2);
        assert!(search_names(&index, "tailneedle", SearchMode::Content).is_empty());

        // Raising the text limit must re-extract already indexed files even
        // though their size and mtime did not change.
        let larger = IndexOptions {
            max_text_kb: 2,
            ..small.clone()
        };
        let report = index
            .reindex(&larger, &AtomicBool::new(false), |_| {})
            .expect("reindex with larger text limit");
        assert_eq!(report.extracted, 2);
        assert_eq!(report.unchanged, 0);
        assert_eq!(index.options(), larger);
        assert_eq!(
            search_names(&index, "tailneedle", SearchMode::Content),
            vec!["long.txt"]
        );

        // A no-op run after the new limit is applied stays incremental.
        let report = index
            .reindex(&larger, &AtomicBool::new(false), |_| {})
            .expect("no-op reindex");
        assert_eq!(report.extracted, 0);
        assert_eq!(report.unchanged, 2);

        // If a limit change is cancelled, the previous options stay active so
        // the next retry re-extracts truncated files instead of skipping them.
        let even_larger = IndexOptions {
            max_text_kb: 3,
            ..small.clone()
        };
        let cancel = AtomicBool::new(true);
        let report = index
            .reindex(&even_larger, &cancel, |_| {})
            .expect("cancelled reindex");
        assert!(report.cancelled);
        assert_eq!(index.options(), larger);
        let report = index
            .reindex(&even_larger, &AtomicBool::new(false), |_| {})
            .expect("retry reindex");
        assert_eq!(report.extracted, 2);
        assert_eq!(index.options(), even_larger);
    }

    #[test]
    fn reopening_an_initialized_index_does_not_write() {
        let base = tempfile::tempdir().expect("tempdir");
        let data = DataPaths::at(base.path().join("data"));
        let root = base.path().join("Downloads");
        fs::create_dir_all(&root).expect("mkdir");
        write_file(&root.join("a.txt"), b"alpha", 1_700_000_000);
        let total_changes = |index: &SearchIndex| -> i64 {
            index
                .connection()
                .query_row("SELECT total_changes()", [], |row| row.get(0))
                .expect("total_changes")
        };
        let mut index = open(&data, &root);
        index
            .reindex(&IndexOptions::default(), &AtomicBool::new(false), |_| {})
            .expect("reindex");
        assert!(total_changes(&index) > 0);
        drop(index);

        let reopened = open(&data, &root);
        assert_eq!(
            total_changes(&reopened),
            0,
            "stats/search opens must not write to an initialized index"
        );
        assert_eq!(reopened.stats().expect("stats").files, 1);
    }

    #[test]
    fn first_cancelled_run_keeps_disabled_content_mode_after_reopen() {
        let base = tempfile::tempdir().expect("tempdir");
        let data = DataPaths::at(base.path().join("data"));
        let root = base.path().join("Downloads");
        fs::create_dir_all(&root).expect("mkdir");
        write_file(&root.join("a.txt"), b"Rust content", 1_700_000_000);

        let mut index = open(&data, &root);
        let disabled = IndexOptions {
            include_content: false,
            ..IndexOptions::default()
        };
        let report = index
            .reindex(&disabled, &AtomicBool::new(true), |_| {})
            .expect("cancelled first reindex");
        assert!(report.cancelled);
        assert_eq!(index.options(), disabled);
        drop(index);

        let reopened = open(&data, &root);
        assert_eq!(reopened.options(), disabled);

        // Case-sensitive on-the-fly content search must not read files when
        // content indexing is disabled, even after the early cancellation.
        let mut query = SearchQuery::new("Rust");
        query.mode = SearchMode::Content;
        query.case_sensitive = true;
        let mut progress = |_| {};
        let results = reopened
            .search(&query, &AtomicBool::new(false), &mut progress)
            .expect("search");
        assert!(results.hits.is_empty());
    }

    #[test]
    fn remap_relocated_rejects_unsafe_paths() {
        let base = tempfile::tempdir().expect("tempdir");
        let data = DataPaths::at(base.path().join("data"));
        let root = base.path().join("Downloads");
        fs::create_dir_all(&root).expect("mkdir");
        write_file(&root.join("a.txt"), b"alpha", 1_700_000_000);
        let mut index = open(&data, &root);
        index
            .reindex(&IndexOptions::default(), &AtomicBool::new(false), |_| {})
            .expect("reindex");

        let updated = index
            .remap_relocated(&[
                ("a.txt".to_owned(), "../outside.txt".to_owned()),
                ("a.txt".to_owned(), "/absolute.txt".to_owned()),
            ])
            .expect("remap");
        assert_eq!(updated, 0);
        assert_eq!(
            search_names(&index, "alpha", SearchMode::Content),
            vec!["a.txt"]
        );
        assert!(index
            .connection()
            .query_row(
                "SELECT rel_path FROM files WHERE rel_path LIKE '%a.txt'",
                [],
                |row| row.get::<_, String>(0)
            )
            .is_ok());
    }

    #[test]
    fn ocr_indexes_photo_text_and_can_be_disabled_again() {
        let availability = OcrTool::detect();
        let OcrAvailability::Available(tool) = availability else {
            eprintln!("Tesseract is not available; skipping OCR index test");
            return;
        };
        if tool.usable_languages("rus+eng").is_empty() {
            eprintln!("Tesseract has neither rus nor eng; skipping OCR index test");
            return;
        }

        let base = tempfile::tempdir().expect("tempdir");
        let data = DataPaths::at(base.path().join("data"));
        let root = base.path().join("Downloads");
        fs::create_dir_all(&root).expect("mkdir");
        write_file(
            &root.join("2024/01/15/Photos/scan.png"),
            include_bytes!("testdata/ocr-sample.png"),
            1_700_000_000,
        );
        write_file(&root.join("notes.txt"), b"plain needle text", 1_700_000_001);

        let options = IndexOptions {
            ocr_enabled: true,
            ocr_languages: "rus+eng".to_owned(),
            ..IndexOptions::default()
        };
        let mut index = open(&data, &root);
        let report = index
            .reindex(&options, &AtomicBool::new(false), |_| {})
            .expect("reindex with OCR");
        assert!(!report.cancelled, "{report:?}");
        assert_eq!(report.errors, 0, "{report:?}");
        assert_eq!(report.total_files, 2);
        assert_eq!(report.extracted, 2);
        assert_eq!(report.added_or_updated, 2);
        assert_eq!(state_of(&index, "scan.png"), "ocr_ok");
        assert_eq!(state_of(&index, "notes.txt"), "ok");
        let stats = index.stats().expect("stats");
        assert_eq!(stats.files, 2);
        assert_eq!(stats.with_content, 2);
        assert_eq!(index.options(), options);

        let run = |index: &SearchIndex, query: &mut SearchQuery| -> Vec<String> {
            let mut progress = |_| {};
            index
                .search(query, &AtomicBool::new(false), &mut progress)
                .expect("search")
                .hits
                .into_iter()
                .map(|hit| hit.name)
                .collect()
        };

        // FTS: OCR text is only searched when include_ocr is enabled.
        let mut query = SearchQuery::new("SORTER");
        query.mode = SearchMode::Content;
        assert!(run(&index, &mut query).is_empty());
        query.include_ocr = true;
        assert_eq!(run(&index, &mut query), vec!["scan.png"]);

        let mut progress = |_| {};
        let results = index
            .search(&query, &AtomicBool::new(false), &mut progress)
            .expect("search");
        let snippet = results.hits[0].snippet.as_deref().expect("snippet");
        assert!(snippet.to_uppercase().contains("SORTER"), "{snippet}");

        // On-the-fly regex/case-sensitive content search also uses stored OCR text.
        let mut regex_query = SearchQuery::new("SORTER");
        regex_query.mode = SearchMode::Content;
        regex_query.regex = true;
        assert!(run(&index, &mut regex_query).is_empty());
        regex_query.include_ocr = true;
        assert_eq!(run(&index, &mut regex_query), vec!["scan.png"]);

        let mut case_query = SearchQuery::new("SORTER OCR");
        case_query.mode = SearchMode::Content;
        case_query.case_sensitive = true;
        case_query.include_ocr = true;
        assert_eq!(run(&index, &mut case_query), vec!["scan.png"]);

        // Unchanged files are not OCR'd again.
        let report = index
            .reindex(&options, &AtomicBool::new(false), |_| {})
            .expect("second reindex");
        assert_eq!(report.extracted, 0);
        assert_eq!(report.unchanged, 2);

        // Disabling OCR clears the OCR text and the ocr_ok state.
        let disabled = IndexOptions {
            ocr_enabled: false,
            ..options.clone()
        };
        let report = index
            .reindex(&disabled, &AtomicBool::new(false), |_| {})
            .expect("reindex without OCR");
        assert_eq!(report.extracted, 0);
        assert_eq!(report.added_or_updated, 1);
        assert_eq!(report.unchanged, 1);
        assert_eq!(state_of(&index, "scan.png"), "skipped");
        assert_eq!(index.stats().expect("stats").with_content, 1);
        let mut query = SearchQuery::new("SORTER");
        query.mode = SearchMode::Content;
        query.include_ocr = true;
        assert!(run(&index, &mut query).is_empty());

        // Re-enabling OCR processes only the photo again.
        let report = index
            .reindex(&options, &AtomicBool::new(false), |_| {})
            .expect("reindex with OCR again");
        assert_eq!(report.extracted, 1);
        assert_eq!(state_of(&index, "scan.png"), "ocr_ok");
        assert_eq!(index.stats().expect("stats").with_content, 2);
    }

    #[test]
    fn ocr_pass_time_limit_stops_without_updating_current_file() {
        let base = tempfile::tempdir().expect("tempdir");
        let data = DataPaths::at(base.path().join("data"));
        let root = base.path().join("Downloads");
        fs::create_dir_all(&root).expect("mkdir");
        write_file(
            &root.join("2024/01/15/Photos/scan.png"),
            include_bytes!("testdata/ocr-sample.png"),
            1_700_000_000,
        );
        let options = IndexOptions {
            ocr_enabled: true,
            ..IndexOptions::default()
        };
        let mut index = open(&data, &root);
        let report = index
            .reindex_impl(
                &options,
                &AtomicBool::new(false),
                |_| {},
                Duration::from_secs(0),
            )
            .expect("reindex with expired OCR deadline");
        assert!(report.cancelled);
        assert!(report.ocr_timed_out);
        assert_eq!(report.total_files, 1);
        assert_eq!(report.added_or_updated, 0);
        assert_eq!(index.stats().expect("stats").files, 0);

        // A later complete run (without OCR) still indexes the file normally.
        let disabled = IndexOptions {
            ocr_enabled: false,
            ..IndexOptions::default()
        };
        let report = index
            .reindex(&disabled, &AtomicBool::new(false), |_| {})
            .expect("reindex without OCR");
        assert_eq!(report.added_or_updated, 1);
        assert_eq!(report.total_files, 1);
        assert_eq!(index.stats().expect("stats").files, 1);
        assert_eq!(state_of(&index, "scan.png"), "skipped");
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_subdirectory_does_not_remove_indexed_rows() {
        use std::os::unix::fs::PermissionsExt;

        let base = tempfile::tempdir().expect("tempdir");
        let data = DataPaths::at(base.path().join("data"));
        let root = base.path().join("Downloads");
        let sub = root.join("sub");
        fs::create_dir_all(&sub).expect("mkdir sub");
        write_file(&sub.join("a.txt"), b"alpha text", 1_700_000_000);
        let mut index = open(&data, &root);
        index
            .reindex(&IndexOptions::default(), &AtomicBool::new(false), |_| {})
            .expect("reindex");

        fs::set_permissions(&sub, fs::Permissions::from_mode(0o000)).expect("chmod 000");
        if fs::read_dir(&sub).is_ok() {
            // Running as root (or on a filesystem ignoring permissions).
            fs::set_permissions(&sub, fs::Permissions::from_mode(0o755)).expect("restore");
            return;
        }
        let report = index
            .reindex(&IndexOptions::default(), &AtomicBool::new(false), |_| {})
            .expect("reindex with unreadable directory");
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o755)).expect("restore");
        assert!(report.errors >= 1);
        assert_eq!(report.removed, 0, "unreadable dir is not a deletion");
        assert_eq!(
            search_names(&index, "alpha", SearchMode::Content),
            vec!["sub/a.txt"]
        );
    }
}

#[cfg(test)]
mod data_dir_tests {
    use super::*;

    #[test]
    fn sorter_data_directory_inside_root_is_not_indexed() {
        let base = tempfile::tempdir().expect("tempdir");
        let root = base.path().join("Downloads");
        fs::create_dir_all(root.join("2024/01/15/Документы")).expect("mkdir");
        fs::write(root.join("2024/01/15/Документы/a.txt"), b"alpha").expect("write");
        // Put Sorter's data directory inside the searched folder.
        let data = DataPaths::at(root.join("sorter-data"));
        data.ensure_dirs().expect("data dirs");
        fs::write(
            data.root.join("config.json"),
            b"{\"secret\":\"do not index\"}",
        )
        .expect("write config");
        fs::write(data.root.join("private.txt"), b"private data").expect("write private");

        let mut index = SearchIndex::open(&data, &root).expect("open");
        let report = index
            .reindex(&IndexOptions::default(), &AtomicBool::new(false), |_| {})
            .expect("reindex");
        assert_eq!(report.total_files, 1, "only the user file must be indexed");
        assert_eq!(index.stats().expect("stats").files, 1);
        let mut query = SearchQuery::new("private");
        query.mode = crate::search::query::SearchMode::Both;
        let mut progress = |_| {};
        let results = index
            .search(&query, &AtomicBool::new(false), &mut progress)
            .expect("search");
        assert!(
            results.hits.is_empty(),
            "data directory content must stay out of the index"
        );
        assert!(index.index_path().starts_with(data.indexes_dir()));
    }
}
