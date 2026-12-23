//! Read-only duplicate search for a saved folder (T-015).
//!
//! Files are grouped by size first; only files whose size occurs more than once
//! are hashed with SHA-256. Empty files are skipped, and hidden/system files,
//! symlinks and Sorter's own data directory are ignored. Nothing is deleted,
//! moved or modified: the result is a report that the UI can display or export.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::error::CoreError;
use crate::fsutil::sha256_file;
use crate::paths::{is_case_insensitive_fs, normalize_path};

/// Phase of a duplicate search reported to progress callbacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuplicatePhase {
    Scanning,
    Hashing,
}

/// Progress event of [`find_duplicates`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateProgress {
    pub phase: DuplicatePhase,
    /// Files discovered during scanning, or candidates processed during hashing.
    pub done: usize,
    /// Total candidates while hashing; zero while scanning.
    pub total: usize,
    /// Path relative to the scanned root (or the root name if outside it).
    pub current: String,
}

/// A group of files with the same size and SHA-256.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateGroup {
    pub size: u64,
    pub hash: String,
    /// Full paths, sorted case-insensitively for stable output.
    pub files: Vec<PathBuf>,
}

/// Result of one duplicate search pass.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DuplicateReport {
    pub root: PathBuf,
    /// Regular, non-hidden/system files found while scanning.
    pub scanned_files: usize,
    /// Files in same-size groups (size > 0) that were candidates for hashing.
    pub candidate_files: usize,
    /// Candidates actually hashed before completion or cancellation.
    pub hashed_files: usize,
    /// Zero-byte files skipped on purpose.
    pub empty_files: usize,
    /// Read errors during scanning or hashing (unreadable files/folders).
    pub errors: usize,
    pub cancelled: bool,
    /// Duplicate groups sorted by potential savings (largest first).
    pub groups: Vec<DuplicateGroup>,
}

impl DuplicateReport {
    /// Total number of files that belong to duplicate groups.
    pub fn duplicate_files(&self) -> usize {
        self.groups.iter().map(|group| group.files.len()).sum()
    }

    /// Space that could be freed by keeping one copy of each group.
    pub fn wasted_bytes(&self) -> u64 {
        self.groups
            .iter()
            .map(|group| {
                group
                    .size
                    .saturating_mul((group.files.len() as u64).saturating_sub(1))
            })
            .sum()
    }

    /// Report as CSV (`group,size_bytes,sha256,path`), RFC 4180 escaping.
    pub fn to_csv(&self) -> String {
        let mut out = String::from("group,size_bytes,sha256,path\n");
        for (index, group) in self.groups.iter().enumerate() {
            for path in &group.files {
                let _ = writeln!(
                    out,
                    "{},{},{},{}",
                    index + 1,
                    group.size,
                    group.hash,
                    csv_field(&path.to_string_lossy())
                );
            }
        }
        out
    }

    /// Human-readable text report.
    pub fn to_txt(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "Sorter duplicate report");
        let _ = writeln!(out, "Folder: {}", self.root.display());
        let _ = writeln!(out, "Groups: {}", self.groups.len());
        let _ = writeln!(out, "Duplicate files: {}", self.duplicate_files());
        let _ = writeln!(out, "Wasted bytes: {}", self.wasted_bytes());
        let _ = writeln!(out, "Errors: {}", self.errors);
        let _ = writeln!(
            out,
            "Cancelled: {}",
            if self.cancelled { "yes" } else { "no" }
        );
        for (index, group) in self.groups.iter().enumerate() {
            let _ = writeln!(out);
            let _ = writeln!(
                out,
                "Group {}: size={} bytes, files={}, sha256={}",
                index + 1,
                group.size,
                group.files.len(),
                group.hash
            );
            for path in &group.files {
                let _ = writeln!(out, "  {}", path.display());
            }
        }
        out
    }
}

#[derive(Debug, Clone)]
struct ScanFile {
    path: PathBuf,
    rel_path: String,
    size: u64,
}

struct ScanOutcome {
    files: Vec<ScanFile>,
    empty_files: usize,
    errors: usize,
    cancelled: bool,
}

/// Searches `root` recursively for duplicate files by size and SHA-256.
///
/// `skip` (normally Sorter's data directory) and everything below it are
/// ignored. Symlinks, hidden and system files are skipped like in the search
/// index. `progress` is called while scanning and hashing; `cancel` is checked
/// between files and inside SHA-256 chunks. Cancellation returns
/// `Ok(report)` with `cancelled = true` and the groups found so far.
pub fn find_duplicates<F>(
    root: &Path,
    skip: Option<&Path>,
    cancel: &AtomicBool,
    mut progress: F,
) -> Result<DuplicateReport, CoreError>
where
    F: FnMut(DuplicateProgress),
{
    if cancel.load(Ordering::Relaxed) {
        return Ok(DuplicateReport {
            root: normalize_path(root),
            cancelled: true,
            ..DuplicateReport::default()
        });
    }
    let root = normalize_path(root);
    let skip = skip.map(normalize_path);
    let scan = scan_files(&root, skip.as_deref(), cancel, &mut progress)?;
    let mut report = DuplicateReport {
        root: root.clone(),
        scanned_files: scan.files.len(),
        empty_files: scan.empty_files,
        errors: scan.errors,
        cancelled: scan.cancelled,
        ..DuplicateReport::default()
    };
    if report.cancelled {
        return Ok(report);
    }

    // Group only non-empty files by size; unique sizes cannot have duplicates.
    let mut by_size: BTreeMap<u64, Vec<ScanFile>> = BTreeMap::new();
    for file in scan.files {
        if file.size > 0 {
            by_size.entry(file.size).or_default().push(file);
        }
    }
    let mut candidates: Vec<ScanFile> = Vec::new();
    for files in by_size.values_mut() {
        if files.len() < 2 {
            continue;
        }
        files.sort_by_key(|file| path_sort_key(&file.path));
        candidates.extend(files.iter().cloned());
    }
    report.candidate_files = candidates.len();
    let total = candidates.len();

    let mut hashes: HashMap<PathBuf, String> = HashMap::new();
    for file in &candidates {
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            break;
        }
        match sha256_file(&file.path, cancel) {
            Ok(hash) => {
                hashes.insert(file.path.clone(), hash);
            }
            Err(CoreError::Cancelled) => {
                report.cancelled = true;
                break;
            }
            Err(_) => {
                report.errors += 1;
            }
        }
        report.hashed_files += 1;
        progress(DuplicateProgress {
            phase: DuplicatePhase::Hashing,
            done: report.hashed_files,
            total,
            current: file.rel_path.clone(),
        });
    }
    if report.cancelled {
        return Ok(report);
    }

    // Group candidates by (size, hash) without hashing twice.
    let mut grouped: HashMap<(u64, String), Vec<PathBuf>> = HashMap::new();
    for file in &candidates {
        let Some(hash) = hashes.remove(&file.path) else {
            continue;
        };
        grouped
            .entry((file.size, hash))
            .or_default()
            .push(file.path.clone());
    }
    for ((size, hash), mut files) in grouped {
        if files.len() < 2 {
            continue;
        }
        files.sort_by_key(|file| path_sort_key(file));
        report.groups.push(DuplicateGroup { size, hash, files });
    }
    report.groups.sort_by(|a, b| {
        let left = a
            .size
            .saturating_mul((a.files.len() as u64).saturating_sub(1));
        let right = b
            .size
            .saturating_mul((b.files.len() as u64).saturating_sub(1));
        right
            .cmp(&left)
            .then_with(|| b.size.cmp(&a.size))
            .then_with(|| a.hash.cmp(&b.hash))
    });
    Ok(report)
}

fn scan_files<F>(
    root: &Path,
    skip: Option<&Path>,
    cancel: &AtomicBool,
    progress: &mut F,
) -> Result<ScanOutcome, CoreError>
where
    F: FnMut(DuplicateProgress),
{
    let mut outcome = ScanOutcome {
        files: Vec::new(),
        empty_files: 0,
        errors: 0,
        cancelled: false,
    };
    let mut stack: Vec<(PathBuf, String)> = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            outcome.cancelled = true;
            return Ok(outcome);
        }
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if prefix.is_empty() => return Err(CoreError::Io(err)),
            Err(_) => {
                outcome.errors += 1;
                continue;
            }
        };
        for entry in entries {
            if cancel.load(Ordering::Relaxed) {
                outcome.cancelled = true;
                return Ok(outcome);
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    outcome.errors += 1;
                    continue;
                }
            };
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(_) => {
                    outcome.errors += 1;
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
                        outcome.errors += 1;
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
                        outcome.errors += 1;
                        continue;
                    }
                };
                if hidden_or_system(&name, &meta) {
                    continue;
                }
                let size = meta.len();
                if size == 0 {
                    outcome.empty_files += 1;
                }
                progress(DuplicateProgress {
                    phase: DuplicatePhase::Scanning,
                    done: outcome.files.len() + 1,
                    total: 0,
                    current: rel_path.clone(),
                });
                outcome.files.push(ScanFile {
                    path,
                    rel_path,
                    size,
                });
            }
        }
    }
    Ok(outcome)
}

fn path_sort_key(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    if is_case_insensitive_fs() {
        text.to_lowercase()
    } else {
        text
    }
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

fn csv_field(value: &str) -> String {
    if value.contains(',') || value.contains('"') || value.contains('\n') || value.contains('\r') {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn write_file(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        fs::write(path, bytes).expect("write");
    }

    fn find(root: &Path, skip: Option<&Path>) -> DuplicateReport {
        find_duplicates(root, skip, &AtomicBool::new(false), |_| {}).expect("find duplicates")
    }

    #[test]
    fn groups_duplicates_across_nested_folders_and_ignores_hidden_and_empty() {
        let base = tempfile::tempdir().expect("tempdir");
        let root = base.path().join("Downloads");
        write_file(&root.join("a.txt"), b"same");
        write_file(&root.join("sub/b.txt"), b"same");
        write_file(&root.join("sub/deep/c.txt"), b"same");
        write_file(&root.join("diff.txt"), b"diff");
        write_file(&root.join("other.txt"), b"unique");
        write_file(&root.join("empty1.txt"), b"");
        write_file(&root.join("sub/empty2.txt"), b"");
        // Hidden/system names must not create a duplicate group.
        write_file(&root.join("Thumbs.db"), b"same");
        write_file(&root.join("desktop.ini"), b"same");
        #[cfg(unix)]
        write_file(&root.join(".hidden.txt"), b"same");

        let mut events = Vec::new();
        let report = find_duplicates(&root, None, &AtomicBool::new(false), |event| {
            events.push(event)
        })
        .expect("find duplicates");

        assert_eq!(report.root, normalize_path(&root));
        assert_eq!(report.scanned_files, 7);
        assert_eq!(report.empty_files, 2);
        assert_eq!(report.candidate_files, 4);
        assert_eq!(report.hashed_files, 4);
        assert_eq!(report.errors, 0);
        assert!(!report.cancelled);
        assert_eq!(report.groups.len(), 1, "groups: {:?}", report.groups);
        let group = &report.groups[0];
        assert_eq!(group.size, 4);
        assert_eq!(
            group.hash,
            sha256_file(&root.join("a.txt"), &AtomicBool::new(false)).expect("hash")
        );
        let expected: Vec<PathBuf> = vec![
            normalize_path(&root.join("a.txt")),
            normalize_path(&root.join("sub/b.txt")),
            normalize_path(&root.join("sub/deep/c.txt")),
        ];
        assert_eq!(group.files, expected);
        assert_eq!(report.duplicate_files(), 3);
        assert_eq!(report.wasted_bytes(), 8);
        assert!(events
            .iter()
            .any(|event| event.phase == DuplicatePhase::Scanning));
        assert!(events.iter().any(|event| {
            event.phase == DuplicatePhase::Hashing && event.done == 4 && event.total == 4
        }));

        // Duplicate search is read-only: every file is still in place.
        for path in [
            root.join("a.txt"),
            root.join("sub/b.txt"),
            root.join("sub/deep/c.txt"),
            root.join("diff.txt"),
            root.join("other.txt"),
            root.join("empty1.txt"),
            root.join("sub/empty2.txt"),
        ] {
            assert!(
                path.is_file(),
                "file must not be moved/deleted {}",
                path.display()
            );
        }
    }

    #[test]
    fn unique_and_empty_files_produce_no_groups() {
        let base = tempfile::tempdir().expect("tempdir");
        let root = base.path().join("Downloads");
        write_file(&root.join("one.txt"), b"one");
        write_file(&root.join("two.txt"), b"two");
        write_file(&root.join("empty1.txt"), b"");
        write_file(&root.join("empty2.txt"), b"");

        let report = find(&root, None);
        assert_eq!(report.scanned_files, 4);
        assert_eq!(report.empty_files, 2);
        assert_eq!(report.candidate_files, 2);
        assert_eq!(report.hashed_files, 2);
        assert!(report.groups.is_empty());
        assert_eq!(report.duplicate_files(), 0);
        assert_eq!(report.wasted_bytes(), 0);
    }

    #[test]
    fn cancellation_stops_hashing_and_keeps_partial_stats() {
        let base = tempfile::tempdir().expect("tempdir");
        let root = base.path().join("Downloads");
        write_file(&root.join("a.bin"), &vec![b'a'; 2048]);
        write_file(&root.join("b.bin"), &vec![b'a'; 2048]);
        write_file(&root.join("c.bin"), &vec![b'a'; 2048]);

        let cancel = Arc::new(AtomicBool::new(false));
        let trigger = Arc::clone(&cancel);
        let report = find_duplicates(&root, None, &cancel, |event| {
            if event.phase == DuplicatePhase::Hashing && event.done == 1 {
                trigger.store(true, Ordering::Relaxed);
            }
        })
        .expect("find duplicates");

        assert!(report.cancelled);
        assert_eq!(report.candidate_files, 3);
        assert_eq!(report.hashed_files, 1);
        assert!(
            report.groups.is_empty(),
            "an incomplete hash pass yields no groups"
        );

        // Cancellation before the pass starts returns an empty cancelled report.
        let early =
            find_duplicates(&root, None, &AtomicBool::new(true), |_| {}).expect("cancelled find");
        assert!(early.cancelled);
        assert_eq!(early.scanned_files, 0);
        assert!(early.groups.is_empty());
    }

    #[test]
    fn data_directory_inside_root_is_skipped() {
        let base = tempfile::tempdir().expect("tempdir");
        let root = base.path().join("Portable");
        let data = root.join("sorter-data");
        write_file(&root.join("a.txt"), b"root-copy");
        write_file(&root.join("b.txt"), b"root-copy");
        write_file(&data.join("journal/copy1.txt"), b"root-copy");
        write_file(&data.join("copy2.txt"), b"root-copy");

        let report = find(&root, Some(&data));
        assert_eq!(report.scanned_files, 2);
        assert_eq!(report.groups.len(), 1);
        assert_eq!(report.groups[0].files.len(), 2);
        assert!(report.groups[0]
            .files
            .iter()
            .all(|path| !path.starts_with(normalize_path(&data))));
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_nested_folder_is_counted_as_error() {
        use std::os::unix::fs::PermissionsExt;

        let base = tempfile::tempdir().expect("tempdir");
        let root = base.path().join("Downloads");
        write_file(&root.join("a.txt"), b"same");
        write_file(&root.join("b.txt"), b"same");
        let locked = root.join("locked");
        fs::create_dir_all(&locked).expect("mkdir");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("chmod");
        let report = find(&root, None);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).expect("restore");
        assert_eq!(report.errors, 1);
        assert_eq!(report.groups.len(), 1);
    }

    #[test]
    fn reports_include_escaped_csv_and_readable_text() {
        let report = DuplicateReport {
            root: PathBuf::from("D:/Downloads"),
            scanned_files: 2,
            candidate_files: 2,
            hashed_files: 2,
            empty_files: 0,
            errors: 0,
            cancelled: false,
            groups: vec![DuplicateGroup {
                size: 123,
                hash: "abc123".to_owned(),
                files: vec![
                    PathBuf::from("D:/Downloads/a,b.txt"),
                    PathBuf::from("D:/Downloads/quote\"file.txt"),
                ],
            }],
        };
        let csv = report.to_csv();
        assert!(csv.starts_with("group,size_bytes,sha256,path\n"));
        assert!(csv.contains("1,123,abc123,\"D:/Downloads/a,b.txt\"\n"));
        assert!(csv.contains("1,123,abc123,\"D:/Downloads/quote\"\"file.txt\"\n"));
        let txt = report.to_txt();
        assert!(txt.contains("Folder: D:/Downloads"));
        assert!(txt.contains("Groups: 1"));
        assert!(txt.contains("sha256=abc123"));
        assert!(txt.contains("D:/Downloads/a,b.txt"));
        assert_eq!(report.duplicate_files(), 2);
        assert_eq!(report.wasted_bytes(), 123);
    }

    #[test]
    fn missing_root_is_an_io_error() {
        let base = tempfile::tempdir().expect("tempdir");
        let missing = base.path().join("missing");
        let err = find_duplicates(&missing, None, &AtomicBool::new(false), |_| {})
            .expect_err("missing root must fail");
        assert!(matches!(err, CoreError::Io(_)), "unexpected error: {err:?}");
    }
}
