use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{Datelike, Local, NaiveDate, SecondsFormat};
use uuid::Uuid;

use crate::classify::FileType;
use crate::config::{ConflictPolicy, DateSource, FolderLanguage, FolderSettings};
use crate::error::CoreError;
use crate::path_guard::{current_path_entries, path_protected_children, same_path, PathGuard};
use crate::paths::path_key;
use crate::scan::{scan_parent_with_progress, EntryKind, ScanProgress, ScanResult, SkippedEntry};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// Conflict is waiting for the user's choice (policy `ask`).
    Pending,
    /// Move to the original target (no conflict).
    Move,
    /// Move to a renamed target (`name (1).ext`).
    Rename,
    /// Do not move this item.
    Skip,
    /// Move to the original target, saving the existing target to backup.
    Overwrite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictChoice {
    Rename,
    Skip,
    Overwrite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanSkipReason {
    AlreadySorted,
    ConflictSkipped,
    RenameExhausted,
    PathProtected,
}

impl PlanSkipReason {
    pub fn code(self) -> &'static str {
        match self {
            Self::AlreadySorted => "already_sorted",
            Self::ConflictSkipped => "conflict_skipped",
            Self::RenameExhausted => "rename_exhausted",
            Self::PathProtected => "path_protected",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictInfo {
    pub target: PathBuf,
    pub existing_is_dir: bool,
    pub conflicting_attachments: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanAttachment {
    pub source: PathBuf,
    pub name: String,
    pub target: PathBuf,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanItem {
    pub source: PathBuf,
    pub name: String,
    pub kind: EntryKind,
    pub file_type: FileType,
    pub date: NaiveDate,
    /// Target computed from date/type before conflict resolution.
    pub target: PathBuf,
    /// Target that will actually be used; `None` for skipped/pending items.
    pub final_target: Option<PathBuf>,
    pub attachments: Vec<PlanAttachment>,
    pub conflict: Option<ConflictInfo>,
    pub resolution: Resolution,
    pub skip_reason: Option<PlanSkipReason>,
    /// True when moving this direct child would affect a directory listed in PATH.
    pub path_protected: bool,
    pub size: u64,
    pub date_source_used: DateSource,
    pub date_fallback: bool,
    pub warnings: Vec<String>,
}

impl PlanItem {
    pub fn is_move(&self) -> bool {
        self.final_target.is_some()
            && matches!(
                self.resolution,
                Resolution::Move | Resolution::Rename | Resolution::Overwrite
            )
    }

    pub fn effective_target(&self) -> Option<&Path> {
        self.final_target.as_deref()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PlanSummary {
    pub total_seen: usize,
    pub items: usize,
    pub to_move: usize,
    pub skipped_scan: usize,
    pub skipped_plan: usize,
    pub conflicts_total: usize,
    pub conflicts_pending: usize,
    pub attachments: usize,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SortPlan {
    pub id: Uuid,
    pub parent: PathBuf,
    pub created_at: String,
    pub policy: ConflictPolicy,
    pub date_source: DateSource,
    pub folder_language: FolderLanguage,
    pub items: Vec<PlanItem>,
    pub skipped: Vec<SkippedEntry>,
    pub scan_total: usize,
    /// Set when the user chose to ignore or accept the PATH warning.
    pub path_warning_acknowledged: bool,
}

impl SortPlan {
    pub fn summary(&self) -> PlanSummary {
        let mut summary = PlanSummary {
            total_seen: self.scan_total,
            items: self.items.len(),
            skipped_scan: self.skipped.len(),
            ..PlanSummary::default()
        };
        for item in &self.items {
            if item.conflict.is_some() {
                summary.conflicts_total += 1;
            }
            match item.resolution {
                Resolution::Pending => summary.conflicts_pending += 1,
                Resolution::Skip => summary.skipped_plan += 1,
                Resolution::Move | Resolution::Rename | Resolution::Overwrite => {
                    summary.to_move += 1;
                    summary.bytes += item.size;
                    summary.attachments += item.attachments.len();
                    summary.bytes += item.attachments.iter().map(|a| a.size).sum::<u64>();
                }
            }
        }
        summary
    }

    pub fn pending_conflicts(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.resolution == Resolution::Pending)
            .count()
    }

    /// Items whose move would affect an entry from PATH and still need a decision.
    pub fn path_warning_items(&self) -> Vec<&PlanItem> {
        if self.path_warning_acknowledged {
            return Vec::new();
        }
        self.items
            .iter()
            .filter(|item| {
                item.path_protected
                    && matches!(
                        item.resolution,
                        Resolution::Pending
                            | Resolution::Move
                            | Resolution::Rename
                            | Resolution::Overwrite
                    )
            })
            .collect()
    }

    pub fn has_pending_path_warning(&self) -> bool {
        !self.path_warning_items().is_empty()
    }

    /// Resolves the PATH warning: `ignore = true` marks protected items as
    /// skipped (they stay in place); `false` keeps them planned ("sort anyway").
    pub fn resolve_path_warning(&mut self, ignore: bool) {
        self.path_warning_acknowledged = true;
        if ignore {
            for item in &mut self.items {
                if item.path_protected && item.resolution != Resolution::Skip {
                    item.resolution = Resolution::Skip;
                    item.final_target = None;
                    item.skip_reason = Some(PlanSkipReason::PathProtected);
                }
            }
        }
    }

    /// Resolves one pending conflict or all pending conflicts (`apply_to_all`).
    pub fn resolve_conflict(
        &mut self,
        index: usize,
        choice: ConflictChoice,
        apply_to_all: bool,
    ) -> Result<(), CoreError> {
        if index >= self.items.len() {
            return Err(CoreError::InvalidInput(format!(
                "plan item index {index} is out of range"
            )));
        }
        if self.items[index].resolution != Resolution::Pending {
            return Err(CoreError::InvalidInput(format!(
                "plan item {} is not a pending conflict",
                self.items[index].name
            )));
        }
        let mut reserved = reserved_targets(&self.items);
        if apply_to_all {
            for item in &mut self.items {
                if item.resolution == Resolution::Pending {
                    resolve_one(item, choice, &mut reserved);
                }
            }
        } else {
            resolve_one(&mut self.items[index], choice, &mut reserved);
        }
        Ok(())
    }
}

fn now_string() -> String {
    Local::now().to_rfc3339_opts(SecondsFormat::Millis, false)
}

fn target_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn reserved_targets(items: &[PlanItem]) -> HashSet<String> {
    let mut reserved = HashSet::new();
    for item in items {
        reserved.insert(path_key(&item.target));
        if let Some(final_target) = &item.final_target {
            reserved.insert(path_key(final_target));
        }
        for attachment in &item.attachments {
            reserved.insert(path_key(&attachment.target));
        }
    }
    reserved
}

fn conflict_for(item: &PlanItem) -> Option<ConflictInfo> {
    let target_meta = fs::symlink_metadata(&item.target).ok();
    let conflicting_attachments: Vec<PathBuf> = item
        .attachments
        .iter()
        .filter(|attachment| target_exists(&attachment.target))
        .map(|attachment| attachment.target.clone())
        .collect();
    if target_meta.is_none() && conflicting_attachments.is_empty() {
        None
    } else {
        Some(ConflictInfo {
            target: item.target.clone(),
            existing_is_dir: target_meta.is_some_and(|meta| meta.is_dir()),
            conflicting_attachments,
        })
    }
}

fn renamed_path(original: &Path, n: u32, is_dir: bool) -> PathBuf {
    let parent = original.parent().unwrap_or_else(|| Path::new(""));
    let name = original
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let new_name = if is_dir {
        format!("{name} ({n})")
    } else {
        match original.extension() {
            Some(ext) => {
                let stem = original
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| name.clone());
                format!("{stem} ({n}).{}", ext.to_string_lossy())
            }
            None => format!("{name} ({n})"),
        }
    };
    parent.join(new_name)
}

fn find_available(original: &Path, is_dir: bool, reserved: &HashSet<String>) -> Option<PathBuf> {
    for n in 1..=9999 {
        let candidate = renamed_path(original, n, is_dir);
        if !target_exists(&candidate) && !reserved.contains(&path_key(&candidate)) {
            return Some(candidate);
        }
    }
    None
}

/// Returns the first free `name (n).ext` / `name (n)` path next to `original`.
///
/// Used by undo when the original source is occupied and the operation policy
/// allows renaming instead of overwriting.
pub(crate) fn available_renamed_path(original: &Path, is_dir: bool) -> Option<PathBuf> {
    find_available(original, is_dir, &HashSet::new())
}

fn resolve_one(item: &mut PlanItem, choice: ConflictChoice, reserved: &mut HashSet<String>) {
    match choice {
        ConflictChoice::Skip => {
            item.resolution = Resolution::Skip;
            item.final_target = None;
            item.skip_reason = Some(PlanSkipReason::ConflictSkipped);
        }
        ConflictChoice::Overwrite => {
            item.resolution = Resolution::Overwrite;
            item.final_target = Some(item.target.clone());
            item.skip_reason = None;
        }
        ConflictChoice::Rename => {
            let is_dir = item.kind == EntryKind::Dir;
            let mut new_primary = item.target.clone();
            if target_exists(&item.target) {
                match find_available(&item.target, is_dir, reserved) {
                    Some(candidate) => {
                        reserved.insert(path_key(&candidate));
                        new_primary = candidate;
                    }
                    None => {
                        item.resolution = Resolution::Skip;
                        item.final_target = None;
                        item.skip_reason = Some(PlanSkipReason::RenameExhausted);
                        return;
                    }
                }
            }
            let target_dir = new_primary
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default();
            for attachment in &mut item.attachments {
                attachment.target = target_dir.join(&attachment.name);
                if target_exists(&attachment.target) {
                    match find_available(&attachment.target, false, reserved) {
                        Some(candidate) => {
                            reserved.insert(path_key(&candidate));
                            attachment.target = candidate;
                        }
                        None => {
                            item.resolution = Resolution::Skip;
                            item.final_target = None;
                            item.skip_reason = Some(PlanSkipReason::RenameExhausted);
                            return;
                        }
                    }
                }
            }
            item.resolution = Resolution::Rename;
            item.final_target = Some(new_primary);
            item.skip_reason = None;
        }
    }
}

fn date_parts(date: NaiveDate) -> (String, String, String) {
    (
        format!("{:04}", date.year()),
        format!("{:02}", date.month()),
        format!("{:02}", date.day()),
    )
}

fn plan_items_from_scan(scan: &ScanResult, settings: &FolderSettings) -> Vec<PlanItem> {
    scan.entries
        .iter()
        .map(|entry| {
            let (year, month, day) = date_parts(entry.date);
            let folder_type = if entry.kind == EntryKind::Dir {
                FileType::Folders
            } else {
                entry.file_type
            };
            let target = scan
                .parent
                .join(&year)
                .join(&month)
                .join(&day)
                .join(folder_type.folder_name(settings.folder_language))
                .join(&entry.name);
            let target_dir = target.parent().map(Path::to_path_buf).unwrap_or_default();
            let attachments = entry
                .attachments
                .iter()
                .map(|attachment| PlanAttachment {
                    source: attachment.path.clone(),
                    name: attachment.name.clone(),
                    target: target_dir.join(&attachment.name),
                    size: attachment.size,
                })
                .collect();
            let warnings = if entry.date_fallback {
                vec!["date_fallback".to_owned()]
            } else {
                Vec::new()
            };
            PlanItem {
                source: entry.path.clone(),
                name: entry.name.clone(),
                kind: entry.kind,
                file_type: entry.file_type,
                date: entry.date,
                target,
                final_target: None,
                attachments,
                conflict: None,
                resolution: Resolution::Pending,
                skip_reason: None,
                path_protected: false,
                size: entry.size,
                date_source_used: entry.date_source_used,
                date_fallback: entry.date_fallback,
                warnings,
            }
        })
        .collect()
}

/// Scans `parent` and builds a deterministic sort plan with conflict resolution.
///
/// The current process `PATH` is checked after scanning: direct children that
/// are, or contain, PATH entries are flagged (`PlanItem::path_protected`) and
/// require an explicit decision via `SortPlan::resolve_path_warning` before
/// execution.
pub fn build_plan(
    parent: &Path,
    settings: &FolderSettings,
    guard: &PathGuard,
) -> Result<SortPlan, CoreError> {
    let cancel = AtomicBool::new(false);
    build_plan_with_progress(parent, settings, guard, &cancel, &mut |_| {})
}

/// Builds a sort plan with cancellation checks and scan progress.
///
/// Cancellation returns [`CoreError::Cancelled`] without creating a plan or
/// modifying the file system.
pub fn build_plan_with_progress(
    parent: &Path,
    settings: &FolderSettings,
    guard: &PathGuard,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(ScanProgress),
) -> Result<SortPlan, CoreError> {
    let path_entries = current_path_entries();
    build_plan_with_path_entries_progress(parent, settings, guard, &path_entries, cancel, progress)
}

#[cfg(test)]
pub(crate) fn build_plan_with_path_entries(
    parent: &Path,
    settings: &FolderSettings,
    guard: &PathGuard,
    path_entries: &[PathBuf],
) -> Result<SortPlan, CoreError> {
    let cancel = AtomicBool::new(false);
    build_plan_with_path_entries_progress(
        parent,
        settings,
        guard,
        path_entries,
        &cancel,
        &mut |_| {},
    )
}

pub(crate) fn build_plan_with_path_entries_progress(
    parent: &Path,
    settings: &FolderSettings,
    guard: &PathGuard,
    path_entries: &[PathBuf],
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(ScanProgress),
) -> Result<SortPlan, CoreError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(CoreError::Cancelled);
    }
    let scan = scan_parent_with_progress(parent, settings, guard, cancel, progress)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(CoreError::Cancelled);
    }
    let protected_children = path_protected_children(&scan.parent, path_entries);
    let mut items = plan_items_from_scan(&scan, settings);
    for item in &mut items {
        item.path_protected = protected_children
            .iter()
            .any(|protected| same_path(protected, &item.source));
    }
    let mut reserved = reserved_targets(&items);

    for item in &mut items {
        if cancel.load(Ordering::Relaxed) {
            return Err(CoreError::Cancelled);
        }
        if path_key(&item.source) == path_key(&item.target) {
            item.resolution = Resolution::Skip;
            item.final_target = None;
            item.skip_reason = Some(PlanSkipReason::AlreadySorted);
            continue;
        }
        let conflict = conflict_for(item);
        if conflict.is_none() {
            item.resolution = Resolution::Move;
            item.final_target = Some(item.target.clone());
            continue;
        }
        item.conflict = conflict;
        match settings.conflict_policy {
            ConflictPolicy::Rename => resolve_one(item, ConflictChoice::Rename, &mut reserved),
            ConflictPolicy::Skip => resolve_one(item, ConflictChoice::Skip, &mut reserved),
            ConflictPolicy::Overwrite => {
                resolve_one(item, ConflictChoice::Overwrite, &mut reserved)
            }
            ConflictPolicy::Ask => {
                item.resolution = Resolution::Pending;
                item.final_target = None;
            }
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(CoreError::Cancelled);
    }

    Ok(SortPlan {
        id: Uuid::new_v4(),
        parent: scan.parent,
        created_at: now_string(),
        policy: settings.conflict_policy,
        date_source: settings.date_source,
        folder_language: settings.folder_language,
        items,
        skipped: scan.skipped,
        scan_total: scan.total_seen,
        path_warning_acknowledged: false,
    })
}

#[cfg(test)]
mod tests {
    #![allow(deprecated)]

    use super::*;
    use std::fs::File;
    use std::io::Write;
    use std::time::{Duration, UNIX_EPOCH};

    fn safe_tempdir() -> tempfile::TempDir {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp");
        fs::create_dir_all(&base).expect("create test temp base");
        let base = dunce::canonicalize(&base).expect("canonical test temp base");
        tempfile::Builder::new()
            .prefix("sorter-plan-")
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
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir parent");
        }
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

    fn item<'a>(plan: &'a SortPlan, name: &str) -> &'a PlanItem {
        plan.items
            .iter()
            .find(|item| item.name == name)
            .expect("plan item")
    }

    #[test]
    fn builds_targets_for_files_folders_and_attachments() {
        let (_base, parent, guard) = setup();
        let a = parent.join("a.txt");
        write_file(&a, b"hello");
        set_mtime(&a, 1_600_000_000);
        let photo = parent.join("photo.JPG");
        write_file(&photo, b"jpg");
        set_mtime(&photo, 1_600_086_400);
        let folder = parent.join("sub");
        fs::create_dir(&folder).expect("mkdir");
        write_file(&folder.join("inner.txt"), b"inner");
        set_mtime(&folder, 1_600_172_800);
        let report = parent.join("Report.docx");
        write_file(&report, b"doc");
        write_file(&parent.join("~$Report.docx"), b"lock");
        write_file(&parent.join("Thumbs.db"), b"sys");

        let settings = FolderSettings::new(&parent);
        let plan = build_plan(&parent, &settings, &guard).expect("plan");

        let a_item = item(&plan, "a.txt");
        assert_eq!(a_item.resolution, Resolution::Move);
        assert_eq!(
            a_item.final_target.as_deref(),
            Some(
                parent
                    .join("2020")
                    .join("09")
                    .join("13")
                    .join("Текстовые документы")
                    .join("a.txt")
            )
            .as_deref()
        );
        assert_eq!(a_item.date, local_date(1_600_000_000));
        assert!(a_item.conflict.is_none());

        let photo_item = item(&plan, "photo.JPG");
        assert_eq!(photo_item.file_type, FileType::Photo);
        assert_eq!(
            photo_item.final_target.as_deref(),
            Some(
                parent
                    .join("2020")
                    .join("09")
                    .join("14")
                    .join("Фото")
                    .join("photo.JPG")
            )
            .as_deref()
        );

        let folder_item = item(&plan, "sub");
        assert_eq!(folder_item.kind, EntryKind::Dir);
        assert_eq!(
            folder_item.final_target.as_deref(),
            Some(
                parent
                    .join("2020")
                    .join("09")
                    .join("15")
                    .join("Папки")
                    .join("sub")
            )
            .as_deref()
        );

        let expected_report_date = {
            let meta = fs::metadata(&report).expect("meta");
            let dt: chrono::DateTime<chrono::Local> = meta.modified().expect("mtime").into();
            dt.date_naive()
        };
        let report_item = item(&plan, "Report.docx");
        assert_eq!(report_item.attachments.len(), 1);
        let expected_att = parent
            .join(expected_report_date.format("%Y").to_string())
            .join(expected_report_date.format("%m").to_string())
            .join(expected_report_date.format("%d").to_string())
            .join("Текстовые документы")
            .join("~$Report.docx");
        assert_eq!(report_item.attachments[0].target, expected_att);
        assert_eq!(report_item.date, expected_report_date);
        assert!(plan.skipped.iter().any(|s| s.name == "Thumbs.db"));

        let summary = plan.summary();
        assert_eq!(summary.to_move, 4);
        assert_eq!(summary.conflicts_total, 0);
        assert_eq!(summary.attachments, 1);
        assert_eq!(summary.skipped_scan, 1);
    }

    #[test]
    fn english_folder_language_uses_english_names() {
        let (_base, parent, guard) = setup();
        let file = parent.join("a.txt");
        write_file(&file, b"x");
        set_mtime(&file, 1_600_000_000);
        let folder = parent.join("sub");
        fs::create_dir(&folder).expect("mkdir");
        let mut settings = FolderSettings::new(&parent);
        settings.folder_language = FolderLanguage::En;
        let plan = build_plan(&parent, &settings, &guard).expect("plan");
        assert!(item(&plan, "a.txt").target.ends_with("Documents/a.txt"));
        assert!(item(&plan, "sub").target.ends_with("Folders/sub"));
    }

    #[test]
    fn files_outside_include_filter_target_other_folder() {
        let (_base, parent, guard) = setup();
        let txt = parent.join("a.txt");
        write_file(&txt, b"text");
        set_mtime(&txt, 1_600_000_000);
        let bin = parent.join("data.bin");
        write_file(&bin, b"binary");
        set_mtime(&bin, 1_600_000_000);
        let excluded = parent.join("secret.log");
        write_file(&excluded, b"log");
        set_mtime(&excluded, 1_600_000_000);

        let mut settings = FolderSettings::new(&parent);
        settings.include_groups.clear();
        settings.include_globs = vec!["*.txt".to_owned()];
        settings.exclude_globs = vec!["secret*".to_owned()];
        let plan = build_plan(&parent, &settings, &guard).expect("plan");

        let txt_item = item(&plan, "a.txt");
        assert_eq!(txt_item.file_type, FileType::Documents);
        assert!(txt_item.target.ends_with("Текстовые документы/a.txt"));

        let bin_item = item(&plan, "data.bin");
        assert_eq!(bin_item.file_type, FileType::Other);
        assert_eq!(bin_item.resolution, Resolution::Move);
        assert!(
            bin_item
                .final_target
                .as_deref()
                .is_some_and(|path| path.ends_with("Прочее/data.bin")),
            "unexpected target: {:?}",
            bin_item.final_target
        );
        assert!(
            plan.skipped.iter().any(|entry| entry.name == "secret.log"),
            "excluded file must stay in place"
        );
    }

    #[test]
    fn unselected_filter_groups_target_other_folder() {
        let (_base, parent, guard) = setup();
        let photo = parent.join("photo.jpg");
        write_file(&photo, b"jpg");
        set_mtime(&photo, 1_600_000_000);
        let txt = parent.join("a.txt");
        write_file(&txt, b"text");
        set_mtime(&txt, 1_600_000_000);

        let mut settings = FolderSettings::new(&parent);
        settings.include_groups = vec!["photo".to_owned()];
        let plan = build_plan(&parent, &settings, &guard).expect("plan");

        let photo_item = item(&plan, "photo.jpg");
        assert_eq!(photo_item.file_type, FileType::Photo);
        assert!(photo_item.target.ends_with("Фото/photo.jpg"));

        let txt_item = item(&plan, "a.txt");
        assert_eq!(txt_item.file_type, FileType::Other);
        assert!(
            txt_item
                .final_target
                .as_deref()
                .is_some_and(|path| path.ends_with("Прочее/a.txt")),
            "unexpected target: {:?}",
            txt_item.final_target
        );
    }

    #[test]
    fn path_entries_protect_direct_children_and_require_decision() {
        let (_base, parent, guard) = setup();
        write_file(&parent.join("tool.exe"), b"exe");
        write_file(&parent.join("doc.txt"), b"doc");
        fs::create_dir_all(parent.join("bin").join("sub")).expect("mkdir bin");
        fs::create_dir_all(parent.join("docs")).expect("mkdir docs");

        let settings = FolderSettings::new(&parent);
        let path_entries = vec![parent.join("bin").join("sub")];
        let plan =
            build_plan_with_path_entries(&parent, &settings, &guard, &path_entries).expect("plan");

        assert!(item(&plan, "bin").path_protected);
        assert!(!item(&plan, "tool.exe").path_protected);
        assert!(!item(&plan, "docs").path_protected);
        assert!(plan.has_pending_path_warning());
        let names: Vec<&str> = plan
            .path_warning_items()
            .iter()
            .map(|warning| warning.name.as_str())
            .collect();
        assert_eq!(names, vec!["bin"]);

        // Ignore: protected folder is skipped, the rest still moves.
        let mut ignored = plan.clone();
        ignored.resolve_path_warning(true);
        assert!(!ignored.has_pending_path_warning());
        let bin = item(&ignored, "bin");
        assert_eq!(bin.resolution, Resolution::Skip);
        assert_eq!(bin.skip_reason, Some(PlanSkipReason::PathProtected));
        assert!(bin.final_target.is_none());
        assert_eq!(item(&ignored, "tool.exe").resolution, Resolution::Move);
        assert_eq!(ignored.summary().to_move, 3);

        // Sort anyway: warning acknowledged, folder stays planned.
        let mut proceed = plan;
        proceed.resolve_path_warning(false);
        assert!(!proceed.has_pending_path_warning());
        assert_eq!(item(&proceed, "bin").resolution, Resolution::Move);
        assert_eq!(proceed.summary().to_move, 4);
    }

    #[test]
    fn path_equal_to_parent_protects_direct_files_only() {
        let (_base, parent, guard) = setup();
        write_file(&parent.join("tool.exe"), b"exe");
        write_file(&parent.join("note.txt"), b"text");
        fs::create_dir(parent.join("bin")).expect("mkdir bin");

        let settings = FolderSettings::new(&parent);
        let plan =
            build_plan_with_path_entries(&parent, &settings, &guard, std::slice::from_ref(&parent))
                .expect("plan");
        assert!(item(&plan, "tool.exe").path_protected);
        assert!(item(&plan, "note.txt").path_protected);
        assert!(!item(&plan, "bin").path_protected);

        let mut ignored = plan;
        ignored.resolve_path_warning(true);
        assert_eq!(item(&ignored, "tool.exe").resolution, Resolution::Skip);
        assert_eq!(item(&ignored, "note.txt").resolution, Resolution::Skip);
        assert_eq!(item(&ignored, "bin").resolution, Resolution::Move);
    }

    #[test]
    fn skip_policy_marks_conflict_as_skipped() {
        let (_base, parent, guard) = setup();
        let source = parent.join("a.txt");
        write_file(&source, b"new");
        set_mtime(&source, 1_600_000_000);
        let target = parent
            .join("2020")
            .join("09")
            .join("13")
            .join("Текстовые документы")
            .join("a.txt");
        write_file(&target, b"old");

        let mut settings = FolderSettings::new(&parent);
        settings.conflict_policy = ConflictPolicy::Skip;
        let plan = build_plan(&parent, &settings, &guard).expect("plan");
        let a = item(&plan, "a.txt");
        assert!(a.conflict.is_some());
        assert_eq!(a.resolution, Resolution::Skip);
        assert!(a.final_target.is_none());
        assert_eq!(a.skip_reason, Some(PlanSkipReason::ConflictSkipped));
        let summary = plan.summary();
        assert_eq!(summary.to_move, 0);
        assert_eq!(summary.conflicts_total, 1);
        assert_eq!(summary.conflicts_pending, 0);
    }

    #[test]
    fn overwrite_policy_keeps_original_target() {
        let (_base, parent, guard) = setup();
        let source = parent.join("a.txt");
        write_file(&source, b"new");
        set_mtime(&source, 1_600_000_000);
        let target = parent
            .join("2020")
            .join("09")
            .join("13")
            .join("Текстовые документы")
            .join("a.txt");
        write_file(&target, b"old");

        let mut settings = FolderSettings::new(&parent);
        settings.conflict_policy = ConflictPolicy::Overwrite;
        let plan = build_plan(&parent, &settings, &guard).expect("plan");
        let a = item(&plan, "a.txt");
        assert_eq!(a.resolution, Resolution::Overwrite);
        assert_eq!(a.final_target.as_deref(), Some(target.as_path()));
        assert!(a.conflict.is_some());
    }

    #[test]
    fn rename_policy_avoids_existing_and_reserved_targets() {
        let (_base, parent, guard) = setup();
        let a = parent.join("a.txt");
        write_file(&a, b"new a");
        set_mtime(&a, 1_600_000_000);
        let a1 = parent.join("a (1).txt");
        write_file(&a1, b"new a1");
        set_mtime(&a1, 1_600_000_000);
        let dir = parent
            .join("2020")
            .join("09")
            .join("13")
            .join("Текстовые документы");
        write_file(&dir.join("a.txt"), b"existing a");
        write_file(&dir.join("a (1).txt"), b"existing a1");

        let mut settings = FolderSettings::new(&parent);
        settings.conflict_policy = ConflictPolicy::Rename;
        let plan = build_plan(&parent, &settings, &guard).expect("plan");
        let a_item = item(&plan, "a.txt");
        assert_eq!(a_item.resolution, Resolution::Rename);
        assert_eq!(
            a_item.final_target.as_deref(),
            Some(dir.join("a (2).txt").as_path()),
            "a (1).txt is occupied and must be skipped"
        );
        let a1_item = item(&plan, "a (1).txt");
        assert_eq!(a1_item.resolution, Resolution::Rename);
        assert_eq!(
            a1_item.final_target.as_deref(),
            Some(dir.join("a (1) (1).txt").as_path())
        );
    }

    #[test]
    fn rename_policy_renames_conflicting_attachments() {
        let (_base, parent, guard) = setup();
        let source = parent.join("doc.txt");
        write_file(&source, b"doc");
        set_mtime(&source, 1_600_000_000);
        let temp = parent.join("doc.txt.tmp");
        write_file(&temp, b"tmp");
        let dir = parent
            .join("2020")
            .join("09")
            .join("13")
            .join("Текстовые документы");
        write_file(&dir.join("doc.txt.tmp"), b"existing temp");

        let mut settings = FolderSettings::new(&parent);
        settings.conflict_policy = ConflictPolicy::Rename;
        let plan = build_plan(&parent, &settings, &guard).expect("plan");
        let doc = item(&plan, "doc.txt");
        assert_eq!(doc.resolution, Resolution::Rename);
        assert_eq!(
            doc.final_target.as_deref(),
            Some(dir.join("doc.txt").as_path())
        );
        assert_eq!(doc.attachments.len(), 1);
        assert_eq!(doc.attachments[0].target, dir.join("doc.txt (1).tmp"));
    }

    #[test]
    fn ask_policy_waits_for_resolution_and_apply_to_all() {
        let (_base, parent, guard) = setup();
        for name in ["a.txt", "b.txt"] {
            let path = parent.join(name);
            write_file(&path, b"new");
            set_mtime(&path, 1_600_000_000);
        }
        let dir = parent
            .join("2020")
            .join("09")
            .join("13")
            .join("Текстовые документы");
        write_file(&dir.join("a.txt"), b"old a");
        write_file(&dir.join("b.txt"), b"old b");

        let settings = FolderSettings::new(&parent);
        assert_eq!(settings.conflict_policy, ConflictPolicy::Ask);
        let mut plan = build_plan(&parent, &settings, &guard).expect("plan");
        assert_eq!(plan.pending_conflicts(), 2);
        assert_eq!(plan.summary().conflicts_pending, 2);

        let a_index = plan
            .items
            .iter()
            .position(|i| i.name == "a.txt")
            .expect("a");
        plan.resolve_conflict(a_index, ConflictChoice::Rename, false)
            .expect("resolve one");
        assert_eq!(plan.pending_conflicts(), 1);
        let a = item(&plan, "a.txt");
        assert_eq!(a.resolution, Resolution::Rename);
        assert_eq!(
            a.final_target.as_deref(),
            Some(dir.join("a (1).txt").as_path())
        );

        let b_index = plan
            .items
            .iter()
            .position(|i| i.name == "b.txt")
            .expect("b");
        plan.resolve_conflict(b_index, ConflictChoice::Skip, true)
            .expect("resolve all");
        assert_eq!(plan.pending_conflicts(), 0);
        assert_eq!(item(&plan, "b.txt").resolution, Resolution::Skip);
        assert_eq!(plan.summary().to_move, 1);
    }

    #[test]
    fn resolve_conflict_rejects_non_pending_or_bad_index() {
        let (_base, parent, guard) = setup();
        let file = parent.join("a.txt");
        write_file(&file, b"x");
        let settings = FolderSettings::new(&parent);
        let mut plan = build_plan(&parent, &settings, &guard).expect("plan");
        let index = plan
            .items
            .iter()
            .position(|i| i.name == "a.txt")
            .expect("a");
        assert!(plan
            .resolve_conflict(index, ConflictChoice::Skip, false)
            .is_err());
        assert!(plan
            .resolve_conflict(99, ConflictChoice::Skip, false)
            .is_err());
    }

    #[test]
    fn build_plan_with_progress_reports_and_cancels() {
        let (_base, parent, guard) = setup();
        for name in ["a.txt", "b.txt"] {
            write_file(&parent.join(name), b"x");
        }
        let settings = FolderSettings::new(&parent);
        let cancel = AtomicBool::new(false);
        let mut calls = 0usize;
        let plan = build_plan_with_progress(&parent, &settings, &guard, &cancel, &mut |event| {
            calls += 1;
            assert_eq!(event.total, 2);
            assert!(event.current.is_some());
        })
        .expect("plan");
        assert_eq!(calls, 2);
        assert_eq!(plan.items.len(), 2);

        let cancel = AtomicBool::new(false);
        let mut calls = 0usize;
        let result = build_plan_with_progress(&parent, &settings, &guard, &cancel, &mut |event| {
            calls += 1;
            if event.done == 1 {
                cancel.store(true, Ordering::Relaxed);
            }
        });
        assert!(matches!(result, Err(CoreError::Cancelled)));
        assert!(calls >= 1);
        assert!(parent.join("a.txt").exists() && parent.join("b.txt").exists());
    }
}
