//! Headless automatic sorting and schedule parsing (T-016).
//!
//! The UI and OS integration live in `sorter-app`; this module contains the
//! testable core: parsing `daily@HH:MM`, selecting enabled folders for a
//! trigger, building a safe plan, executing it, and writing an append-only
//! autosort log without file names or contents.

use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{Local, SecondsFormat};

use crate::config::{AppConfig, AutosortSettings, AutosortTrigger, ConflictPolicy, FolderSettings};
use crate::error::CoreError;
use crate::execute::execute_plan;
use crate::journal::{ItemState, OperationStatus};
use crate::path_guard::PathGuard;
use crate::paths::DataPaths;
use crate::plan::{build_plan, PlanSummary, Resolution};

/// Max size of `logs/autosort.log` before it is rotated to `autosort.log.1`.
pub const AUTOSORT_LOG_MAX_BYTES: u64 = 1024 * 1024;

/// A daily local-time schedule (`daily@HH:MM`, 24-hour clock).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct DailySchedule {
    pub hour: u8,
    pub minute: u8,
}

impl DailySchedule {
    /// Canonical stored form, for example `daily@03:00`.
    pub fn label(&self) -> String {
        format!("daily@{:02}:{:02}", self.hour, self.minute)
    }

    /// 24-hour time form for schedulers, for example `03:00`.
    pub fn time_label(&self) -> String {
        format!("{:02}:{:02}", self.hour, self.minute)
    }

    /// File-name friendly form (`0300`).
    pub fn compact(&self) -> String {
        format!("{:02}{:02}", self.hour, self.minute)
    }
}

/// Parses the supported schedule format `daily@HH:MM` (strictly two digits
/// for hours and minutes, 24-hour clock).
pub fn parse_daily_schedule(text: &str) -> Option<DailySchedule> {
    let trimmed = text.trim();
    let rest = trimmed.strip_prefix("daily@")?;
    let bytes = rest.as_bytes();
    if bytes.len() != 5 || bytes[2] != b':' {
        return None;
    }
    if !bytes[0].is_ascii_digit()
        || !bytes[1].is_ascii_digit()
        || !bytes[3].is_ascii_digit()
        || !bytes[4].is_ascii_digit()
    {
        return None;
    }
    let hour = rest[0..2].parse::<u8>().ok()?;
    let minute = rest[3..5].parse::<u8>().ok()?;
    if hour > 23 || minute > 59 {
        return None;
    }
    Some(DailySchedule { hour, minute })
}

/// Which enabled autosort folders a headless run should process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutosortSelector {
    /// Manually invoked headless run: process all enabled folders.
    All,
    /// Logon trigger: only folders with `trigger = logon`.
    Logon,
    /// Scheduled trigger: only folders with `trigger = schedule` and this time.
    Schedule(DailySchedule),
}

impl AutosortSelector {
    pub fn matches(&self, settings: &AutosortSettings) -> bool {
        if !settings.enabled {
            return false;
        }
        match self {
            AutosortSelector::All => true,
            AutosortSelector::Logon => settings.trigger == AutosortTrigger::Logon,
            AutosortSelector::Schedule(target) => {
                settings.trigger == AutosortTrigger::Schedule
                    && parse_daily_schedule(&settings.schedule).as_ref() == Some(target)
            }
        }
    }

    pub fn label(&self) -> String {
        match self {
            AutosortSelector::All => "all".to_owned(),
            AutosortSelector::Logon => "logon".to_owned(),
            AutosortSelector::Schedule(schedule) => format!("schedule:{}", schedule.label()),
        }
    }
}

/// Result of one folder in a headless run (no file names, only counts).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AutosortFolderResult {
    pub folder: PathBuf,
    pub planned: usize,
    pub moved: usize,
    pub skipped: usize,
    pub failed: usize,
    pub cancelled: bool,
    pub operation_id: Option<String>,
    pub error: Option<String>,
}

impl AutosortFolderResult {
    pub fn has_error(&self) -> bool {
        self.error.is_some() || self.failed > 0 || self.cancelled
    }
}

/// Result of one headless autosort pass.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AutosortReport {
    pub results: Vec<AutosortFolderResult>,
    pub log_path: PathBuf,
}

impl AutosortReport {
    pub fn moved(&self) -> usize {
        self.results.iter().map(|result| result.moved).sum()
    }

    pub fn skipped(&self) -> usize {
        self.results.iter().map(|result| result.skipped).sum()
    }

    pub fn failed(&self) -> usize {
        self.results.iter().map(|result| result.failed).sum()
    }

    /// Number of folders with an error, failed item or cancellation.
    pub fn errors(&self) -> usize {
        self.results
            .iter()
            .filter(|result| result.has_error())
            .count()
    }

    pub fn cancelled(&self) -> bool {
        self.results.iter().any(|result| result.cancelled)
    }
}

/// Runs enabled folders selected by `selector` and returns a report.
///
/// Safety rules for headless runs:
/// - blocked/missing folders are skipped and reported, other folders continue;
/// - `conflict_policy = ask` is treated as `skip` (never asks or overwrites);
/// - a pending PATH warning is resolved by skipping protected items;
/// - all moves go through the normal journal (`execute_plan`), so they can be
///   undone from the UI;
/// - one summary line per folder is appended to `<data>/logs/autosort.log`.
pub fn run_autosort(
    config: &AppConfig,
    paths: &DataPaths,
    selector: &AutosortSelector,
    cancel: &AtomicBool,
) -> Result<AutosortReport, CoreError> {
    paths.ensure_dirs()?;
    let log_path = paths.logs_dir().join("autosort.log");
    let guard = PathGuard::new(paths.root.clone());
    let mut report = AutosortReport {
        results: Vec::new(),
        log_path,
    };
    append_autosort_log(
        paths,
        &format!(
            "run start selector={} folders={}",
            selector.label(),
            config.folders.len()
        ),
    );

    for folder in config.folders.values() {
        if !selector.matches(&folder.autosort) {
            continue;
        }
        if cancel.load(Ordering::Relaxed) {
            report.results.push(AutosortFolderResult {
                folder: folder.path.clone(),
                cancelled: true,
                error: Some("cancelled".to_owned()),
                ..AutosortFolderResult::default()
            });
            break;
        }
        let result = run_folder(folder, paths, &guard, cancel);
        log_folder_result(paths, selector, &result);
        report.results.push(result);
    }

    append_autosort_log(
        paths,
        &format!(
            "run end selector={} folders={} moved={} skipped={} failed={} errors={} cancelled={}",
            selector.label(),
            report.results.len(),
            report.moved(),
            report.skipped(),
            report.failed(),
            report.errors(),
            report.cancelled()
        ),
    );
    Ok(report)
}

fn run_folder(
    folder: &FolderSettings,
    paths: &DataPaths,
    guard: &PathGuard,
    cancel: &AtomicBool,
) -> AutosortFolderResult {
    let mut result = AutosortFolderResult {
        folder: folder.path.clone(),
        ..AutosortFolderResult::default()
    };
    if folder.path.as_os_str().is_empty() {
        result.error = Some("empty folder path".to_owned());
        return result;
    }
    if let Err(block) = guard.check(&folder.path) {
        result.error = Some(format!(
            "blocked: {} ({})",
            block.reason(),
            block.path.display()
        ));
        return result;
    }
    if !folder.path.is_dir() {
        result.error = Some("folder not found".to_owned());
        return result;
    }

    let mut settings = folder.clone();
    if settings.conflict_policy == ConflictPolicy::Ask {
        settings.conflict_policy = ConflictPolicy::Skip;
    }
    let mut plan = match build_plan(&folder.path, &settings, guard) {
        Ok(plan) => plan,
        Err(err) => {
            result.error = Some(err.to_string());
            return result;
        }
    };
    // Headless mode never asks: keep PATH-protected entries in place and sort
    // the rest. This is the same choice as "ignore these folders" in the UI.
    if plan.has_pending_path_warning() {
        plan.resolve_path_warning(true);
    }
    let summary: PlanSummary = plan.summary();
    result.planned = summary.to_move;
    if summary.to_move == 0 {
        result.skipped = summary.skipped_scan + summary.skipped_plan;
        return result;
    }
    if cancel.load(Ordering::Relaxed) {
        result.cancelled = true;
        result.error = Some("cancelled".to_owned());
        return result;
    }

    match execute_plan(&plan, paths, cancel, &mut |_| {}) {
        Ok(operation) => {
            result.operation_id = Some(operation.id.clone());
            result.moved = 0;
            result.skipped = 0;
            result.failed = 0;
            let mut count = |state: ItemState| match state {
                ItemState::Moved => result.moved += 1,
                ItemState::Skipped => result.skipped += 1,
                ItemState::Failed => result.failed += 1,
                ItemState::Cancelled => result.cancelled = true,
                _ => {}
            };
            for item in &operation.items {
                count(item.state);
                for attachment in &item.attachments {
                    count(attachment.state);
                }
            }
            if operation.status == OperationStatus::Cancelled {
                result.cancelled = true;
            }
            // Items planned but skipped by conflict/PATH rules are not in the
            // journal operation; include them in the skipped count.
            let skipped_in_plan = plan
                .items
                .iter()
                .filter(|item| item.resolution == Resolution::Skip)
                .count()
                + plan.skipped.len();
            result.skipped = result.skipped.max(skipped_in_plan);
        }
        Err(err) => {
            result.error = Some(err.to_string());
        }
    }
    result
}

fn log_folder_result(
    paths: &DataPaths,
    selector: &AutosortSelector,
    result: &AutosortFolderResult,
) {
    let mut line = format!(
        "selector={} folder=\"{}\" planned={} moved={} skipped={} failed={} cancelled={}",
        selector.label(),
        result.folder.display(),
        result.planned,
        result.moved,
        result.skipped,
        result.failed,
        result.cancelled
    );
    if let Some(id) = &result.operation_id {
        let _ = write!(line, " operation={id}");
    }
    if let Some(error) = &result.error {
        let _ = write!(line, " error=\"{}\"", single_line(error));
    }
    append_autosort_log(paths, &line);
}

/// Appends one timestamped line to `logs/autosort.log`, rotating the file to
/// `autosort.log.1` once it reaches [`AUTOSORT_LOG_MAX_BYTES`].
///
/// Logging failures are intentionally ignored: a log problem must not prevent
/// or roll back user file moves. Only counts/folder paths/errors are logged;
/// file names, contents and search queries never are.
pub fn append_autosort_log(paths: &DataPaths, message: &str) {
    let logs_dir = paths.logs_dir();
    if fs::create_dir_all(&logs_dir).is_err() {
        return;
    }
    let log_path = logs_dir.join("autosort.log");
    let too_big = fs::metadata(&log_path)
        .map(|meta| meta.len() >= AUTOSORT_LOG_MAX_BYTES)
        .unwrap_or(false);
    if too_big {
        let rotated = logs_dir.join("autosort.log.1");
        // Only Sorter's own rotated log is removed here.
        let _ = fs::remove_file(&rotated);
        let _ = fs::rename(&log_path, &rotated);
    }
    let line = format!(
        "{} [autosort] {}\n",
        Local::now().to_rfc3339_opts(SecondsFormat::Millis, false),
        single_line(message)
    );
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&log_path) {
        let _ = file.write_all(line.as_bytes());
    }
}

fn single_line(text: &str) -> String {
    text.chars()
        .map(|ch| if ch == '\n' || ch == '\r' { ' ' } else { ch })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::OperationKind;
    use crate::paths::path_key;
    use std::time::{Duration, UNIX_EPOCH};

    /// Path guard blocks `%TEMP%` on Windows (it lives under AppData), so
    /// autosort tests use the workspace `target/test-tmp` directory instead.
    fn test_dir() -> tempfile::TempDir {
        let base =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp");
        fs::create_dir_all(&base).expect("test tmp dir");
        let base = dunce::canonicalize(&base).expect("canonical test tmp dir");
        tempfile::Builder::new()
            .prefix("autosort-")
            .tempdir_in(&base)
            .expect("tempdir")
    }

    fn write_file(path: &std::path::Path, bytes: &[u8], mtime_secs: u64) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        fs::write(path, bytes).expect("write");
        let file = fs::OpenOptions::new()
            .write(true)
            .open(path)
            .expect("open for times");
        file.set_times(
            fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(mtime_secs)),
        )
        .expect("set mtime");
    }

    fn config_with_folder(paths: &DataPaths, folder: &std::path::Path) -> AppConfig {
        let mut config = AppConfig::default();
        let mut settings = FolderSettings::new(folder);
        settings.path = folder.to_path_buf();
        config.folders.insert(path_key(folder), settings);
        let _ = paths;
        config
    }

    #[test]
    fn parses_daily_schedule_strictly() {
        assert_eq!(
            parse_daily_schedule("daily@03:00"),
            Some(DailySchedule { hour: 3, minute: 0 })
        );
        assert_eq!(
            parse_daily_schedule(" daily@23:59 "),
            Some(DailySchedule {
                hour: 23,
                minute: 59
            })
        );
        let schedule = DailySchedule { hour: 7, minute: 5 };
        assert_eq!(schedule.label(), "daily@07:05");
        assert_eq!(schedule.time_label(), "07:05");
        assert_eq!(schedule.compact(), "0705");
        for bad in [
            "",
            "daily@3:00",
            "daily@24:00",
            "daily@12:60",
            "daily@-1:00",
            "daily@12",
            "hourly@03:00",
            "2026-12-23T03:00",
        ] {
            assert_eq!(parse_daily_schedule(bad), None, "should reject {bad:?}");
        }
    }

    #[test]
    fn logon_run_sorts_enabled_folder_and_skips_ask_conflicts() {
        let base = test_dir();
        let paths = DataPaths::at(base.path().join("data"));
        let root = base.path().join("Downloads");
        let disabled = base.path().join("Disabled");
        let day = root.join("2024/01/15/Текстовые документы");
        let noon_utc = 1_705_320_000;
        write_file(&root.join("fresh.txt"), b"fresh", noon_utc);
        // Same date target as fresh.txt: creates a conflict for the Ask policy.
        write_file(&root.join("note.txt"), b"new note", noon_utc);
        write_file(&day.join("note.txt"), b"existing note", noon_utc);
        write_file(&disabled.join("keep.txt"), b"keep", noon_utc);

        let mut config = config_with_folder(&paths, &root);
        {
            let settings = config.folders.get_mut(&path_key(&root)).expect("folder");
            settings.autosort.enabled = true;
            settings.autosort.trigger = AutosortTrigger::Logon;
            settings.conflict_policy = ConflictPolicy::Ask;
        }
        let mut disabled_folder = FolderSettings::new(&disabled);
        disabled_folder.path = disabled.clone();
        disabled_folder.autosort.enabled = false;
        config.folders.insert(path_key(&disabled), disabled_folder);

        let report = run_autosort(
            &config,
            &paths,
            &AutosortSelector::Logon,
            &AtomicBool::new(false),
        )
        .expect("run");
        assert_eq!(report.results.len(), 1);
        let result = &report.results[0];
        assert_eq!(result.folder, root);
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(result.moved, 1);
        // The Ask conflict is skipped, and the existing `2024` date container
        // directory is skipped by the planner as a DateFolder.
        assert_eq!(result.skipped, 2, "ask conflict must be skipped");
        assert_eq!(result.failed, 0);
        assert!(!result.cancelled);
        assert!(result.operation_id.is_some());
        assert_eq!(report.moved(), 1);
        assert_eq!(report.errors(), 0);

        assert!(day.join("fresh.txt").is_file());
        assert!(!root.join("fresh.txt").exists());
        // Conflict kept both files intact (original note.txt was not moved).
        assert!(root.join("note.txt").is_file());
        assert_eq!(
            fs::read(day.join("note.txt")).expect("read"),
            b"existing note"
        );
        // Disabled folder was not touched.
        assert!(disabled.join("keep.txt").is_file());

        // Journal contains one completed sort operation for the folder.
        let journal = crate::journal::Journal::new(&paths);
        let ops = journal.list_operations().expect("journal");
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].kind, OperationKind::Sort);
        assert_eq!(ops[0].status, OperationStatus::Completed);
        assert_eq!(ops[0].parent, root);

        // Log contains counts and the folder but never file names/contents.
        let log = fs::read_to_string(&report.log_path).expect("log");
        assert!(log.contains("selector=logon"), "{log}");
        assert!(log.contains("moved=1"), "{log}");
        assert!(log.contains("Downloads"), "{log}");
        assert!(
            !log.contains("fresh.txt"),
            "log must not contain file names: {log}"
        );
        assert!(
            !log.contains("note.txt"),
            "log must not contain file names: {log}"
        );
    }

    #[test]
    fn schedule_selector_matches_only_matching_enabled_folders() {
        let base = test_dir();
        let paths = DataPaths::at(base.path().join("data"));
        let root_logon = base.path().join("Logon");
        let root_sched = base.path().join("Scheduled");
        write_file(&root_logon.join("a.txt"), b"a", 1_705_320_000);
        write_file(&root_sched.join("b.txt"), b"b", 1_705_320_000);

        let mut config = config_with_folder(&paths, &root_logon);
        {
            let settings = config
                .folders
                .get_mut(&path_key(&root_logon))
                .expect("logon folder");
            settings.autosort.enabled = true;
            settings.autosort.trigger = AutosortTrigger::Logon;
        }
        let mut scheduled = FolderSettings::new(&root_sched);
        scheduled.path = root_sched.clone();
        scheduled.autosort.enabled = true;
        scheduled.autosort.trigger = AutosortTrigger::Schedule;
        scheduled.autosort.schedule = "daily@04:30".to_owned();
        config.folders.insert(path_key(&root_sched), scheduled);

        // Wrong time: nothing runs.
        let report = run_autosort(
            &config,
            &paths,
            &AutosortSelector::Schedule(DailySchedule { hour: 3, minute: 0 }),
            &AtomicBool::new(false),
        )
        .expect("run");
        assert!(report.results.is_empty());
        assert!(root_sched.join("b.txt").is_file());

        // Matching time: only the scheduled folder runs.
        let report = run_autosort(
            &config,
            &paths,
            &AutosortSelector::Schedule(DailySchedule {
                hour: 4,
                minute: 30,
            }),
            &AtomicBool::new(false),
        )
        .expect("run");
        assert_eq!(report.results.len(), 1);
        assert_eq!(report.results[0].folder, root_sched);
        assert_eq!(report.moved(), 1);
        assert!(!root_sched.join("b.txt").exists());
        assert!(root_logon.join("a.txt").is_file());
        assert!(root_sched
            .join("2024/01/15/Текстовые документы/b.txt")
            .is_file());

        // "All" runs the logon folder too.
        let report = run_autosort(
            &config,
            &paths,
            &AutosortSelector::All,
            &AtomicBool::new(false),
        )
        .expect("run");
        assert_eq!(report.results.len(), 2);
        assert!(!root_logon.join("a.txt").exists());
    }

    #[test]
    fn missing_and_blocked_folders_are_reported_without_stopping_others() {
        let base = test_dir();
        let paths = DataPaths::at(base.path().join("data"));
        let missing = base.path().join("Missing");
        let good = base.path().join("Good");
        write_file(&good.join("a.txt"), b"a", 1_700_000_000);

        let mut config = config_with_folder(&paths, &missing);
        {
            let settings = config
                .folders
                .get_mut(&path_key(&missing))
                .expect("missing folder");
            settings.autosort.enabled = true;
        }
        // A folder equal to Sorter's own data directory is blocked by guard.
        let mut blocked = FolderSettings::new(&paths.root);
        blocked.path = paths.root.clone();
        blocked.autosort.enabled = true;
        config.folders.insert(path_key(&paths.root), blocked);
        let mut good_settings = FolderSettings::new(&good);
        good_settings.path = good.clone();
        good_settings.autosort.enabled = true;
        config.folders.insert(path_key(&good), good_settings);

        let report = run_autosort(
            &config,
            &paths,
            &AutosortSelector::All,
            &AtomicBool::new(false),
        )
        .expect("run");
        assert_eq!(report.results.len(), 3);
        let missing_result = report
            .results
            .iter()
            .find(|result| result.folder == missing)
            .expect("missing result");
        assert!(missing_result
            .error
            .as_deref()
            .unwrap_or("")
            .contains("not found"));
        let blocked_result = report
            .results
            .iter()
            .find(|result| result.folder == paths.root)
            .expect("blocked result");
        assert!(blocked_result.error.is_some());
        let good_result = report
            .results
            .iter()
            .find(|result| result.folder == good)
            .expect("good result");
        assert!(good_result.error.is_none());
        assert_eq!(good_result.moved, 1);
        assert!(!good.join("a.txt").exists());
        assert_eq!(report.errors(), 2);
    }

    #[test]
    fn cancellation_prevents_execution() {
        let base = test_dir();
        let paths = DataPaths::at(base.path().join("data"));
        let root = base.path().join("Downloads");
        write_file(&root.join("a.txt"), b"a", 1_700_000_000);
        let mut config = config_with_folder(&paths, &root);
        config
            .folders
            .get_mut(&path_key(&root))
            .expect("folder")
            .autosort
            .enabled = true;

        let report = run_autosort(
            &config,
            &paths,
            &AutosortSelector::All,
            &AtomicBool::new(true),
        )
        .expect("run");
        assert_eq!(report.results.len(), 1);
        assert!(report.results[0].cancelled);
        assert!(report.cancelled());
        assert!(root.join("a.txt").is_file());
    }

    #[test]
    fn log_rotates_when_it_reaches_the_limit() {
        let base = test_dir();
        let paths = DataPaths::at(base.path().join("data"));
        paths.ensure_dirs().expect("dirs");
        let log = paths.logs_dir().join("autosort.log");
        fs::write(&log, vec![b'x'; AUTOSORT_LOG_MAX_BYTES as usize]).expect("write log");
        append_autosort_log(&paths, "new line");
        let rotated = paths.logs_dir().join("autosort.log.1");
        assert_eq!(
            fs::metadata(&rotated).expect("rotated").len(),
            AUTOSORT_LOG_MAX_BYTES
        );
        let text = fs::read_to_string(&log).expect("log");
        assert!(text.contains("new line"), "{text}");
        assert!(text.contains("[autosort]"), "{text}");
    }
}
