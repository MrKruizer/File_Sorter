use std::collections::HashMap;
use std::fs::{self, Metadata};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::classify::{classify_name, FileType};
use crate::config::{DateSource, FolderSettings};
use crate::date_source::{resolve_file_date, resolve_folder_date};
use crate::error::CoreError;
use crate::path_guard::PathGuard;
use crate::paths::{is_case_insensitive_fs, normalize_path};
use crate::temp_pair::{is_temp_name, resolve_temp_pair, NameIndex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    File,
    Dir,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedAttachment {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedEntry {
    pub path: PathBuf,
    pub name: String,
    pub kind: EntryKind,
    pub file_type: FileType,
    pub date: NaiveDate,
    pub date_source_used: DateSource,
    pub date_fallback: bool,
    pub size: u64,
    pub attachments: Vec<ScannedAttachment>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    Hidden,
    System,
    Symlink,
    ExcludedByFilter,
    TempWithoutPrimary,
    PrimarySkipped,
    SubfoldersDisabled,
    DateFolder,
    Unreadable,
}

impl SkipReason {
    pub fn code(self) -> &'static str {
        match self {
            Self::Hidden => "hidden",
            Self::System => "system",
            Self::Symlink => "symlink",
            Self::ExcludedByFilter => "excluded_by_filter",
            Self::TempWithoutPrimary => "temp_without_primary",
            Self::PrimarySkipped => "primary_skipped",
            Self::SubfoldersDisabled => "subfolders_disabled",
            Self::DateFolder => "date_folder",
            Self::Unreadable => "unreadable",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedEntry {
    pub path: PathBuf,
    pub name: String,
    pub reason: SkipReason,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanResult {
    pub parent: PathBuf,
    pub entries: Vec<ScannedEntry>,
    pub skipped: Vec<SkippedEntry>,
    pub total_seen: usize,
}

/// Progress reported while scanning/classifying a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanProgress {
    pub done: usize,
    pub total: usize,
    pub current: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HiddenKind {
    Hidden,
    System,
}

struct RawEntry {
    path: PathBuf,
    name: String,
    is_dir: bool,
    meta: Metadata,
}

fn is_date_container_name(name: &str) -> bool {
    name.len() == 4 && name.bytes().all(|byte| byte.is_ascii_digit())
}

fn hidden_or_system(name: &str, _meta: &Metadata) -> Option<HiddenKind> {
    let lower = name.to_lowercase();
    if matches!(
        lower.as_str(),
        "thumbs.db" | "desktop.ini" | "$recycle.bin" | "system volume information"
    ) {
        return Some(HiddenKind::System);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let attrs = _meta.file_attributes();
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
        if attrs & FILE_ATTRIBUTE_HIDDEN != 0 {
            return Some(HiddenKind::Hidden);
        }
        if attrs & FILE_ATTRIBUTE_SYSTEM != 0 {
            return Some(HiddenKind::System);
        }
    }
    #[cfg(unix)]
    {
        if name.starts_with('.') {
            return Some(HiddenKind::Hidden);
        }
    }
    None
}

/// Simple glob matching supporting `*` and `?` (case handling is done by the caller).
fn wildcard_match(pattern: &[char], text: &[char]) -> bool {
    let (mut p, mut t) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            mark = t;
            p += 1;
        } else if let Some(star_pos) = star {
            p = star_pos + 1;
            mark += 1;
            t = mark;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

fn glob_match(pattern: &str, text: &str, case_insensitive: bool) -> bool {
    let (pattern, text) = if case_insensitive {
        (pattern.to_lowercase(), text.to_lowercase())
    } else {
        (pattern.to_owned(), text.to_owned())
    };
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    wildcard_match(&p, &t)
}

/// Matches a manual filter pattern against an entry name.
///
/// Plain patterns are globs (`*`, `?`). A leading-dot extension without
/// wildcards (`.txt`, `.tar.gz`) matches files whose name ends with it, so
/// user-typed `.txt` works like `*.txt` even without prior normalization.
fn pattern_matches(pattern: &str, text: &str, case_insensitive: bool) -> bool {
    let trimmed = pattern.trim();
    if trimmed.starts_with('.') && !trimmed.contains('*') && !trimmed.contains('?') {
        if case_insensitive {
            text.to_lowercase().ends_with(&trimmed.to_lowercase())
        } else {
            text.ends_with(trimmed)
        }
    } else {
        glob_match(trimmed, text, case_insensitive)
    }
}

fn matches_any(patterns: &[String], name: &str, case_insensitive: bool) -> bool {
    patterns
        .iter()
        .any(|pattern| pattern_matches(pattern, name, case_insensitive))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FilterDecision {
    /// No filter affects this entry.
    Keep,
    /// Include filter (groups/globs) is set and the entry does not match it.
    ToOther,
    /// Exclude filter (groups/globs) matched; the entry must stay in place.
    Excluded,
}

fn group_selected(groups: &[String], file_type: FileType) -> bool {
    groups
        .iter()
        .any(|group| FileType::from_id(group.trim()) == Some(file_type))
}

/// Combined filter decision for a regular file.
///
/// Manual globs and selected type groups are OR-ed together; exclusion wins
/// over inclusion. Both kinds are checked as booleans, so a file covered by a
/// group and a manual pattern (e.g. "Documents" + `.txt`) is processed once.
fn filter_decision(
    file_type: FileType,
    name: &str,
    settings: &FolderSettings,
    case_insensitive: bool,
) -> FilterDecision {
    if group_selected(&settings.exclude_groups, file_type)
        || matches_any(&settings.exclude_globs, name, case_insensitive)
    {
        return FilterDecision::Excluded;
    }
    if settings.include_groups.is_empty() && settings.include_globs.is_empty() {
        return FilterDecision::Keep;
    }
    if group_selected(&settings.include_groups, file_type)
        || matches_any(&settings.include_globs, name, case_insensitive)
    {
        FilterDecision::Keep
    } else {
        FilterDecision::ToOther
    }
}

/// Folders are structural: only manual globs apply to them, never type groups.
fn folder_filter_decision(
    name: &str,
    settings: &FolderSettings,
    case_insensitive: bool,
) -> FilterDecision {
    if matches_any(&settings.exclude_globs, name, case_insensitive) {
        FilterDecision::Excluded
    } else if !settings.include_globs.is_empty()
        && !matches_any(&settings.include_globs, name, case_insensitive)
    {
        FilterDecision::ToOther
    } else {
        FilterDecision::Keep
    }
}

fn hidden_reason(kind: HiddenKind) -> SkipReason {
    match kind {
        HiddenKind::Hidden => SkipReason::Hidden,
        HiddenKind::System => SkipReason::System,
    }
}

/// Scans the direct children of `parent`.
///
/// Files are classified and dated; direct subfolders become `Folders` entries
/// (moved as a whole). Hidden/system files and symlinks are reported in
/// `skipped`. Exclude filters (`exclude_groups` / `exclude_globs`) leave files
/// in place (`ExcludedByFilter`); files not matched by an active include filter
/// (`include_groups` / `include_globs`) are classified as `Other`
/// (`Прочее`/`Other`) and moved normally. Temporary files are attached to their
/// permanent file or skipped when no permanent file exists.
pub fn scan_parent(
    parent: &Path,
    settings: &FolderSettings,
    guard: &PathGuard,
) -> Result<ScanResult, CoreError> {
    let cancel = AtomicBool::new(false);
    scan_parent_with_progress(parent, settings, guard, &cancel, &mut |_| {})
}

/// Scans `parent` with cancellation checks and per-entry progress.
///
/// Cancellation returns [`CoreError::Cancelled`] without modifying the file
/// system. The existing `scan_parent` is a wrapper with no cancellation.
pub fn scan_parent_with_progress(
    parent: &Path,
    settings: &FolderSettings,
    guard: &PathGuard,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(ScanProgress),
) -> Result<ScanResult, CoreError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(CoreError::Cancelled);
    }
    let parent = normalize_path(parent);
    guard
        .check(&parent)
        .map_err(|block| CoreError::BlockedPath {
            reason: block.reason().to_owned(),
            path: block.path,
        })?;
    let parent_meta = fs::metadata(&parent)?;
    if !parent_meta.is_dir() {
        return Err(CoreError::InvalidInput(format!(
            "not a directory: {}",
            parent.display()
        )));
    }

    let case_insensitive = is_case_insensitive_fs();
    let mut raw: Vec<RawEntry> = Vec::new();
    let mut skipped: Vec<SkippedEntry> = Vec::new();
    let mut total_seen = 0usize;

    for entry in fs::read_dir(&parent)? {
        if cancel.load(Ordering::Relaxed) {
            return Err(CoreError::Cancelled);
        }
        let entry = entry?;
        total_seen += 1;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let file_type = match entry.file_type() {
            Ok(ft) => ft,
            Err(err) => {
                skipped.push(SkippedEntry {
                    path,
                    name,
                    reason: SkipReason::Unreadable,
                    detail: Some(err.to_string()),
                });
                continue;
            }
        };
        if file_type.is_symlink() {
            skipped.push(SkippedEntry {
                path,
                name,
                reason: SkipReason::Symlink,
                detail: None,
            });
            continue;
        }
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(err) => {
                skipped.push(SkippedEntry {
                    path,
                    name,
                    reason: SkipReason::Unreadable,
                    detail: Some(err.to_string()),
                });
                continue;
            }
        };
        raw.push(RawEntry {
            path,
            name,
            is_dir: meta.is_dir(),
            meta,
        });
    }

    let file_names: Vec<String> = raw
        .iter()
        .filter(|entry| !entry.is_dir)
        .map(|entry| entry.name.clone())
        .collect();
    let name_index = NameIndex::new(file_names, case_insensitive);

    // Status of every regular file that can serve as a primary file.
    let mut primary_status: HashMap<String, Option<SkipReason>> = HashMap::new();
    for entry in raw
        .iter()
        .filter(|entry| !entry.is_dir && !is_temp_name(&entry.name))
    {
        if cancel.load(Ordering::Relaxed) {
            return Err(CoreError::Cancelled);
        }
        let file_type = classify_name(&entry.name, &settings.type_overrides);
        let status = hidden_or_system(&entry.name, &entry.meta)
            .map(hidden_reason)
            .or_else(|| {
                (filter_decision(file_type, &entry.name, settings, case_insensitive)
                    == FilterDecision::Excluded)
                    .then_some(SkipReason::ExcludedByFilter)
            });
        primary_status.insert(entry.name.clone(), status);
    }

    let mut entries: Vec<ScannedEntry> = Vec::new();

    // Pass 1: directories and regular (non-temporary) files.
    let total = raw.len();
    for (index, entry) in raw.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(CoreError::Cancelled);
        }
        progress(ScanProgress {
            done: index + 1,
            total,
            current: Some(entry.name.clone()),
        });
        if cancel.load(Ordering::Relaxed) {
            return Err(CoreError::Cancelled);
        }
        if entry.is_dir {
            if let Some(kind) = hidden_or_system(&entry.name, &entry.meta) {
                skipped.push(SkippedEntry {
                    path: entry.path.clone(),
                    name: entry.name.clone(),
                    reason: hidden_reason(kind),
                    detail: None,
                });
                continue;
            }
            if is_date_container_name(&entry.name) {
                skipped.push(SkippedEntry {
                    path: entry.path.clone(),
                    name: entry.name.clone(),
                    reason: SkipReason::DateFolder,
                    detail: None,
                });
                continue;
            }
            if !settings.move_subfolders {
                skipped.push(SkippedEntry {
                    path: entry.path.clone(),
                    name: entry.name.clone(),
                    reason: SkipReason::SubfoldersDisabled,
                    detail: None,
                });
                continue;
            }
            // Folders are structural: when a filter rejects a folder it stays in
            // place instead of being mixed into the "Other" file-type folder.
            if folder_filter_decision(&entry.name, settings, case_insensitive)
                != FilterDecision::Keep
            {
                skipped.push(SkippedEntry {
                    path: entry.path.clone(),
                    name: entry.name.clone(),
                    reason: SkipReason::ExcludedByFilter,
                    detail: None,
                });
                continue;
            }
            entries.push(ScannedEntry {
                path: entry.path.clone(),
                name: entry.name.clone(),
                kind: EntryKind::Dir,
                file_type: FileType::Folders,
                date: resolve_folder_date(&entry.meta),
                date_source_used: DateSource::Modified,
                date_fallback: false,
                size: 0,
                attachments: Vec::new(),
            });
            continue;
        }

        if is_temp_name(&entry.name) {
            continue;
        }

        if let Some(kind) = hidden_or_system(&entry.name, &entry.meta) {
            skipped.push(SkippedEntry {
                path: entry.path.clone(),
                name: entry.name.clone(),
                reason: hidden_reason(kind),
                detail: None,
            });
            continue;
        }
        let classified = classify_name(&entry.name, &settings.type_overrides);
        let filter = filter_decision(classified, &entry.name, settings, case_insensitive);
        if filter == FilterDecision::Excluded {
            skipped.push(SkippedEntry {
                path: entry.path.clone(),
                name: entry.name.clone(),
                reason: SkipReason::ExcludedByFilter,
                detail: None,
            });
            continue;
        }

        let resolved = resolve_file_date(&entry.path, &entry.meta, settings.date_source);
        let file_type = if filter == FilterDecision::ToOther {
            FileType::Other
        } else {
            classified
        };
        entries.push(ScannedEntry {
            path: entry.path.clone(),
            name: entry.name.clone(),
            kind: EntryKind::File,
            file_type,
            date: resolved.date,
            date_source_used: resolved.used,
            date_fallback: resolved.fallback,
            size: entry.meta.len(),
            attachments: Vec::new(),
        });
    }

    // Pass 2: temporary files attach to their permanent file (which already has an entry).
    for entry in &raw {
        if cancel.load(Ordering::Relaxed) {
            return Err(CoreError::Cancelled);
        }
        if entry.is_dir || !is_temp_name(&entry.name) {
            continue;
        }
        let Some(primary) = resolve_temp_pair(&entry.name, &name_index) else {
            skipped.push(SkippedEntry {
                path: entry.path.clone(),
                name: entry.name.clone(),
                reason: SkipReason::TempWithoutPrimary,
                detail: None,
            });
            continue;
        };
        if primary_status.get(&primary).cloned().flatten().is_some() {
            skipped.push(SkippedEntry {
                path: entry.path.clone(),
                name: entry.name.clone(),
                reason: SkipReason::PrimarySkipped,
                detail: Some(primary),
            });
            continue;
        }
        match entries.iter_mut().find(|item| item.name == primary) {
            Some(primary_entry) => primary_entry.attachments.push(ScannedAttachment {
                path: entry.path.clone(),
                name: entry.name.clone(),
                size: entry.meta.len(),
            }),
            None => skipped.push(SkippedEntry {
                path: entry.path.clone(),
                name: entry.name.clone(),
                reason: SkipReason::PrimarySkipped,
                detail: Some(primary),
            }),
        }
    }

    entries.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
    for entry in &mut entries {
        entry.attachments.sort_by_key(|a| a.name.to_lowercase());
    }
    skipped.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });

    Ok(ScanResult {
        parent,
        entries,
        skipped,
        total_seen,
    })
}

#[cfg(test)]
mod tests {
    #![allow(deprecated)]

    use super::*;
    use std::fs::{self, File};
    use std::io::Write;
    use std::time::{Duration, UNIX_EPOCH};

    fn safe_tempdir() -> tempfile::TempDir {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp");
        fs::create_dir_all(&base).expect("create test temp base");
        let base = dunce::canonicalize(&base).expect("canonical test temp base");
        tempfile::Builder::new()
            .prefix("sorter-scan-")
            .tempdir_in(&base)
            .expect("tempdir")
    }

    fn setup() -> (tempfile::TempDir, PathBuf, PathGuard) {
        let base = safe_tempdir();
        let parent = base.path().join("parent");
        fs::create_dir_all(&parent).expect("mkdir parent");
        let guard = PathGuard::new(base.path().join("appdata"));
        (base, parent, guard)
    }

    fn write_file(path: &Path, bytes: &[u8]) {
        let mut file = File::create(path).expect("create file");
        file.write_all(bytes).expect("write file");
    }

    fn set_mtime(path: &Path, unix_seconds: u64) {
        let time = UNIX_EPOCH + Duration::from_secs(unix_seconds);
        filetime::set_file_mtime(path, filetime::FileTime::from_system_time(time))
            .expect("set mtime");
    }

    fn local_date(unix_seconds: u64) -> NaiveDate {
        let time = UNIX_EPOCH + Duration::from_secs(unix_seconds);
        let dt: chrono::DateTime<chrono::Local> = time.into();
        dt.date_naive()
    }

    fn find<'a>(result: &'a ScanResult, name: &str) -> Option<&'a ScannedEntry> {
        result.entries.iter().find(|entry| entry.name == name)
    }

    fn skipped_reason(result: &ScanResult, name: &str) -> Option<SkipReason> {
        result
            .skipped
            .iter()
            .find(|entry| entry.name == name)
            .map(|entry| entry.reason)
    }

    #[test]
    fn glob_matching_supports_star_and_question() {
        assert!(glob_match("*.pdf", "report.pdf", true));
        assert!(glob_match("*.PDF", "report.pdf", true));
        assert!(!glob_match("*.PDF", "report.pdf", false));
        assert!(glob_match("file-?.txt", "file-1.txt", true));
        assert!(!glob_match("file-?.txt", "file-12.txt", true));
        assert!(glob_match("temp_*", "temp_2026", false));
        assert!(glob_match("*", "anything", false));
        assert!(glob_match("exact.txt", "exact.txt", false));
        assert!(!glob_match("exact.txt", "exact.txt.bak", false));
    }

    #[test]
    fn scan_basic_structure_dates_and_folders() {
        let (_base, parent, guard) = setup();
        let unix_seconds = 1_600_000_000;
        let txt = parent.join("a.txt");
        write_file(&txt, b"hello");
        set_mtime(&txt, unix_seconds);
        write_file(&parent.join("Photo.JPG"), b"jpg");
        write_file(&parent.join("doc.pdf"), b"pdf");
        let folder = parent.join("folder");
        fs::create_dir(&folder).expect("mkdir folder");
        write_file(&folder.join("inner.txt"), b"inner");

        let result = scan_parent(&parent, &FolderSettings::new(&parent), &guard).expect("scan");
        assert_eq!(result.total_seen, 4);
        assert_eq!(result.entries.len(), 4);
        assert!(result.skipped.is_empty());

        let a = find(&result, "a.txt").expect("a.txt");
        assert_eq!(a.kind, EntryKind::File);
        assert_eq!(a.file_type, FileType::Documents);
        assert_eq!(a.date, local_date(unix_seconds));
        assert_eq!(a.date_source_used, DateSource::Modified);
        assert!(!a.date_fallback);
        assert_eq!(a.size, 5);

        assert_eq!(
            find(&result, "Photo.JPG").expect("photo").file_type,
            FileType::Photo
        );
        assert_eq!(
            find(&result, "doc.pdf").expect("pdf").file_type,
            FileType::Pdf
        );

        let folder_entry = find(&result, "folder").expect("folder");
        assert_eq!(folder_entry.kind, EntryKind::Dir);
        assert_eq!(folder_entry.file_type, FileType::Folders);
        assert!(folder_entry.attachments.is_empty());
        assert!(
            find(&result, "inner.txt").is_none(),
            "folders are not scanned recursively"
        );
    }

    #[test]
    fn temp_files_attach_to_primary_or_are_skipped() {
        let (_base, parent, guard) = setup();
        for name in [
            "Report.docx",
            "~$Report.docx",
            "Sheet.xlsx",
            ".~lock.Sheet.xlsx#",
            "movie.mp4",
            "movie.mp4.part",
            "orphan.tmp",
            "Thumbs.db",
            "~$Thumbs.db",
        ] {
            write_file(&parent.join(name), b"x");
        }
        let result = scan_parent(&parent, &FolderSettings::new(&parent), &guard).expect("scan");
        assert_eq!(
            result.entries.len(),
            3,
            "entries: {:?}",
            result.entries.iter().map(|e| &e.name).collect::<Vec<_>>()
        );

        let report = find(&result, "Report.docx").expect("report");
        assert_eq!(report.attachments.len(), 1);
        assert_eq!(report.attachments[0].name, "~$Report.docx");
        let sheet = find(&result, "Sheet.xlsx").expect("sheet");
        assert_eq!(sheet.attachments.len(), 1);
        assert_eq!(sheet.attachments[0].name, ".~lock.Sheet.xlsx#");
        let movie = find(&result, "movie.mp4").expect("movie");
        assert_eq!(movie.attachments.len(), 1);
        assert_eq!(movie.attachments[0].name, "movie.mp4.part");

        assert_eq!(
            skipped_reason(&result, "orphan.tmp"),
            Some(SkipReason::TempWithoutPrimary)
        );
        assert_eq!(
            skipped_reason(&result, "~$Thumbs.db"),
            Some(SkipReason::PrimarySkipped)
        );
        assert_eq!(
            skipped_reason(&result, "Thumbs.db"),
            Some(SkipReason::System)
        );
    }

    #[test]
    fn hidden_system_and_exclude_filter_are_skipped() {
        let (_base, parent, guard) = setup();
        for name in ["keep.txt", "skip.log", "Thumbs.db", "desktop.ini"] {
            write_file(&parent.join(name), b"x");
        }
        #[cfg(unix)]
        write_file(&parent.join(".hidden"), b"x");

        let mut settings = FolderSettings::new(&parent);
        settings.exclude_globs.push("*.log".to_owned());
        let result = scan_parent(&parent, &settings, &guard).expect("scan");
        assert!(find(&result, "keep.txt").is_some());
        assert_eq!(
            skipped_reason(&result, "skip.log"),
            Some(SkipReason::ExcludedByFilter)
        );
        assert_eq!(
            skipped_reason(&result, "Thumbs.db"),
            Some(SkipReason::System)
        );
        assert_eq!(
            skipped_reason(&result, "desktop.ini"),
            Some(SkipReason::System)
        );
        #[cfg(unix)]
        assert_eq!(skipped_reason(&result, ".hidden"), Some(SkipReason::Hidden));
    }

    #[test]
    fn include_and_exclude_globs_apply_to_files_and_folders() {
        let (_base, parent, guard) = setup();
        for name in ["a.pdf", "b.txt", "c.jpg", "secret.txt"] {
            write_file(&parent.join(name), b"x");
        }
        fs::create_dir(parent.join("docs")).expect("mkdir docs");
        fs::create_dir(parent.join("other")).expect("mkdir other");

        let mut settings = FolderSettings::new(&parent);
        // Manual include globs restrict only when no include groups are selected.
        settings.include_groups.clear();
        settings.include_globs = vec!["*.pdf".to_owned(), "*.txt".to_owned(), "docs".to_owned()];
        settings.exclude_globs = vec!["secret*".to_owned()];
        let result = scan_parent(&parent, &settings, &guard).expect("scan");
        assert_eq!(
            find(&result, "a.pdf").expect("a.pdf").file_type,
            FileType::Pdf
        );
        assert_eq!(
            find(&result, "b.txt").expect("b.txt").file_type,
            FileType::Documents
        );
        assert!(find(&result, "docs").is_some());
        // Not matching include_globs -> "Other" instead of being skipped.
        assert_eq!(
            find(&result, "c.jpg").expect("c.jpg -> Other").file_type,
            FileType::Other
        );
        // Exclude has priority over include: the file stays in place.
        assert_eq!(
            skipped_reason(&result, "secret.txt"),
            Some(SkipReason::ExcludedByFilter)
        );
        // Folders are not mixed into the "Other" file-type folder.
        assert!(find(&result, "other").is_none());
        assert_eq!(
            skipped_reason(&result, "other"),
            Some(SkipReason::ExcludedByFilter)
        );
    }

    #[test]
    fn filter_leftovers_go_to_other_and_temp_files_follow_their_primary() {
        let (_base, parent, guard) = setup();
        for name in [
            "report.pdf",
            "data.bin",
            "data.bin.part",
            "skip.pdf",
            "skip.pdf.part",
        ] {
            write_file(&parent.join(name), b"x");
        }
        let mut settings = FolderSettings::new(&parent);
        settings.include_groups.clear();
        settings.include_globs = vec!["*.pdf".to_owned()];
        settings.exclude_globs = vec!["skip*".to_owned()];
        let result = scan_parent(&parent, &settings, &guard).expect("scan");

        assert_eq!(
            find(&result, "report.pdf").expect("report.pdf").file_type,
            FileType::Pdf
        );
        let data = find(&result, "data.bin").expect("data.bin");
        assert_eq!(data.file_type, FileType::Other);
        assert_eq!(data.attachments.len(), 1);
        assert_eq!(data.attachments[0].name, "data.bin.part");
        assert_eq!(
            skipped_reason(&result, "skip.pdf"),
            Some(SkipReason::ExcludedByFilter)
        );
        assert_eq!(
            skipped_reason(&result, "skip.pdf.part"),
            Some(SkipReason::PrimarySkipped)
        );
    }

    #[test]
    fn default_all_groups_keep_normal_sorting() {
        let (_base, parent, guard) = setup();
        for name in ["a.txt", "photo.jpg", "data.xyz"] {
            write_file(&parent.join(name), b"x");
        }
        // FolderSettings::new selects all filter groups by default.
        let settings = FolderSettings::new(&parent);
        assert_eq!(settings.include_groups.len(), 16);
        let result = scan_parent(&parent, &settings, &guard).expect("scan");
        assert_eq!(
            find(&result, "a.txt").expect("a.txt").file_type,
            FileType::Documents
        );
        assert_eq!(
            find(&result, "photo.jpg").expect("photo.jpg").file_type,
            FileType::Photo
        );
        assert_eq!(
            find(&result, "data.xyz").expect("data.xyz").file_type,
            FileType::Other
        );
        assert!(result.skipped.is_empty());
    }

    #[test]
    fn filter_groups_and_manual_patterns_work_together_without_duplicates() {
        let (_base, parent, guard) = setup();
        for name in ["a.txt", "photo.jpg", "data.xyz"] {
            write_file(&parent.join(name), b"x");
        }
        let mut settings = FolderSettings::new(&parent);
        settings.include_groups = vec!["photo".to_owned()];
        // `*.txt` and `.txt` both describe the same extension: it must not
        // produce duplicate entries or double processing.
        settings.include_globs = vec!["*.txt".to_owned(), ".txt".to_owned()];
        let result = scan_parent(&parent, &settings, &guard).expect("scan");

        let names: Vec<&str> = result
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(names, vec!["a.txt", "data.xyz", "photo.jpg"]);
        assert_eq!(
            find(&result, "a.txt").expect("a.txt").file_type,
            FileType::Documents,
            "manual pattern includes a.txt"
        );
        assert_eq!(
            find(&result, "photo.jpg").expect("photo.jpg").file_type,
            FileType::Photo,
            "selected group includes photos"
        );
        assert_eq!(
            find(&result, "data.xyz").expect("data.xyz").file_type,
            FileType::Other,
            "not included -> Other"
        );
    }

    #[test]
    fn extension_shorthand_without_normalization_matches_and_exclude_groups_win() {
        let (_base, parent, guard) = setup();
        for name in ["a.txt", "photo.jpg", "video.mp4"] {
            write_file(&parent.join(name), b"x");
        }
        let mut settings = FolderSettings::new(&parent);
        settings.include_groups.clear();
        settings.include_globs = vec![".txt".to_owned()];
        settings.exclude_groups = vec!["documents".to_owned()];
        let result = scan_parent(&parent, &settings, &guard).expect("scan");

        // a.txt matches the manual include filter but is excluded by group.
        assert_eq!(
            skipped_reason(&result, "a.txt"),
            Some(SkipReason::ExcludedByFilter)
        );
        // Not included by include filter -> Other.
        assert_eq!(
            find(&result, "photo.jpg").expect("photo.jpg").file_type,
            FileType::Other
        );
        assert_eq!(
            find(&result, "video.mp4").expect("video.mp4").file_type,
            FileType::Other
        );

        // Without the excluding group, `.txt` includes the file by extension.
        settings.exclude_groups.clear();
        let result = scan_parent(&parent, &settings, &guard).expect("scan");
        assert_eq!(
            find(&result, "a.txt").expect("a.txt").file_type,
            FileType::Documents
        );
    }

    #[test]
    fn date_container_folders_are_not_sorted_as_subfolders() {
        let (_base, parent, guard) = setup();
        fs::create_dir(parent.join("2020")).expect("mkdir 2020");
        write_file(&parent.join("2020").join("a.txt"), b"already sorted");
        fs::create_dir(parent.join("sub")).expect("mkdir sub");
        let result = scan_parent(&parent, &FolderSettings::new(&parent), &guard).expect("scan");
        assert!(find(&result, "2020").is_none());
        assert_eq!(
            skipped_reason(&result, "2020"),
            Some(SkipReason::DateFolder)
        );
        assert!(find(&result, "sub").is_some());
    }

    #[test]
    fn subfolders_can_be_disabled() {
        let (_base, parent, guard) = setup();
        fs::create_dir(parent.join("sub")).expect("mkdir sub");
        let mut settings = FolderSettings::new(&parent);
        settings.move_subfolders = false;
        let result = scan_parent(&parent, &settings, &guard).expect("scan");
        assert!(result.entries.is_empty());
        assert_eq!(
            skipped_reason(&result, "sub"),
            Some(SkipReason::SubfoldersDisabled)
        );
    }

    #[test]
    fn symlinks_are_skipped() {
        let (_base, parent, guard) = setup();
        write_file(&parent.join("target.txt"), b"x");
        #[cfg(windows)]
        {
            // Creating symlinks on Windows may require Developer Mode or elevation;
            // skip the test when the environment does not allow it.
            if std::os::windows::fs::symlink_file(
                parent.join("target.txt"),
                parent.join("link.txt"),
            )
            .is_err()
            {
                return;
            }
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(parent.join("target.txt"), parent.join("link.txt"))
                .expect("symlink file");
        }
        let result = scan_parent(&parent, &FolderSettings::new(&parent), &guard).expect("scan");
        assert!(find(&result, "target.txt").is_some());
        assert_eq!(
            skipped_reason(&result, "link.txt"),
            Some(SkipReason::Symlink)
        );
    }

    #[test]
    fn type_overrides_and_exif_fallback_work_through_scan() {
        let (_base, parent, guard) = setup();
        write_file(&parent.join("app.ts"), b"const x = 1;");
        write_file(&parent.join("photo.jpg"), b"not a real jpeg");
        let mut settings = FolderSettings::new(&parent);
        settings
            .type_overrides
            .insert("ts".to_owned(), "video".to_owned());
        settings.date_source = DateSource::Exif;
        let result = scan_parent(&parent, &settings, &guard).expect("scan");
        assert_eq!(
            find(&result, "app.ts").expect("ts").file_type,
            FileType::Video
        );
        let photo = find(&result, "photo.jpg").expect("photo");
        assert_eq!(photo.file_type, FileType::Photo);
        assert_eq!(photo.date_source_used, DateSource::Modified);
        assert!(photo.date_fallback);
    }

    #[test]
    fn blocked_parent_is_rejected() {
        let (_base, parent, guard) = setup();
        #[cfg(windows)]
        let blocked = PathBuf::from(r"C:\Windows");
        #[cfg(unix)]
        let blocked = PathBuf::from("/etc");
        #[cfg(not(any(windows, unix)))]
        let blocked = parent.join("none");

        let err = scan_parent(&blocked, &FolderSettings::new(&parent), &guard)
            .expect_err("blocked path must fail");
        assert!(
            matches!(err, CoreError::BlockedPath { .. }),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn missing_or_non_directory_parent_is_an_error() {
        let (_base, parent, guard) = setup();
        let missing = parent.join("missing");
        assert!(scan_parent(&missing, &FolderSettings::new(&parent), &guard).is_err());
        let file = parent.join("file.txt");
        write_file(&file, b"x");
        assert!(scan_parent(&file, &FolderSettings::new(&parent), &guard).is_err());
    }

    #[test]
    fn scan_with_progress_reports_entries_and_honours_cancel() {
        let (_base, parent, guard) = setup();
        for name in ["a.txt", "b.txt", "c.txt"] {
            write_file(&parent.join(name), b"x");
        }
        let settings = FolderSettings::new(&parent);
        let cancel = AtomicBool::new(false);
        let mut events = Vec::new();
        let result = scan_parent_with_progress(&parent, &settings, &guard, &cancel, &mut |event| {
            events.push(event);
        })
        .expect("scan");
        assert_eq!(result.entries.len(), 3);
        assert_eq!(events.len(), 3);
        assert_eq!(events.last().expect("last").done, 3);
        assert_eq!(events.last().expect("last").total, 3);
        assert!(events
            .iter()
            .any(|event| event.current.as_deref() == Some("b.txt")));

        let cancel = AtomicBool::new(false);
        let result = scan_parent_with_progress(&parent, &settings, &guard, &cancel, &mut |event| {
            if event.done == 1 {
                cancel.store(true, Ordering::Relaxed);
            }
        });
        assert!(matches!(result, Err(CoreError::Cancelled)));
        assert!(parent.join("a.txt").exists());
    }
}
