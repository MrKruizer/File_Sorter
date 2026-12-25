use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Local;
use slint::{ComponentHandle, ModelRc, SharedString, Timer, TimerMode, VecModel, Weak};
use sorter_core::autosort::parse_daily_schedule;
use sorter_core::backups::cleanup_old_backups;
use sorter_core::batch::{
    build_batch_plan_with_progress, execute_batch_plan, BatchExecProgress, BatchExecutionOutcome,
    BatchExecutionReport, BatchFolderError, BatchPlanProgress, BatchSortPlan,
};
use sorter_core::classify::FileType;
use sorter_core::config::{
    all_filter_group_ids, load_config, normalize_group_list, save_config, AppConfig,
    AutosortTrigger, ConfigNotice, ConflictPolicy, DateSource, FolderLanguage, FolderSettings,
    Theme, UiLanguage,
};
use sorter_core::error::CoreError;
use sorter_core::execute::{execute_plan, ExecProgress};
use sorter_core::journal::{ItemState, Journal, OperationRecord, OperationStatus};
use sorter_core::logging::{self, LogLevel};
use sorter_core::overview::{load_day, scan_overview, DayContents, DayEntry, DayKey, OverviewTree};
use sorter_core::path_guard::{missing_path_entries, PathGuard};
use sorter_core::paths::{normalize_path, path_key, DataPaths};
use sorter_core::plan::{
    build_plan_with_progress, ConflictChoice, PlanItem, PlanSkipReason, PlanSummary, Resolution,
    SortPlan,
};
use sorter_core::scan::{EntryKind, ScanProgress, SkipReason};
use sorter_core::search::duplicates::{
    find_duplicates, DuplicatePhase, DuplicateProgress, DuplicateReport,
};
use sorter_core::search::index::{
    delete_index, IndexOptions, IndexProgress, IndexReport, IndexStats, SearchIndex,
};
use sorter_core::search::ocr::{OcrAvailability, OcrTool};
use sorter_core::search::query::{
    MatchMode, SearchHit, SearchMode, SearchProgress, SearchQuery, SearchResults,
};
use sorter_core::undo::{program_files_operations, undo_block_reason, undo_operation};

use crate::autostart;
use crate::duplicates_view::{
    build_duplicate_rows, duplicate_file_at, duplicate_selected_index, format_duplicate_report,
    format_duplicate_summary, write_report_file,
};
use crate::folder_picker::{pick_folder, PickFolderOutcome};
use crate::i18n::{apply_language, policy_labels, Language, Strings};
use crate::journal_view::{
    format_timestamp, format_undo_result, item_status, legacy_and_path_notice,
    operation_counts_text, operation_title, operation_tone, reason_label, undo_block_label,
};
use crate::ocr_view::{format_ocr_status, ocr_tool_ready};
use crate::overview_view::{chip_label, chip_width, format_modified, is_double_click, tree_label};
use crate::safety_view::{is_outside_profile, user_home_dir};
use crate::search_view::{
    format_index_report, format_index_status, hit_segments, parse_date, parse_extensions,
    parse_size_kb, type_filter_at, type_filter_labels,
};
use crate::settings_form::{
    folder_has_other_language_folders, format_globs, parse_globs, parse_number,
};
use crate::shell::{open_path, reveal_in_folder};
use crate::{
    AppPalette, AppWindow, BatchFolderRow, FilterGroupChip, JournalItemRow, JournalRow,
    OverviewChip, OverviewDayRow, OverviewTreeRow, PlanRow, SearchRow,
};

const MIN_WINDOW_WIDTH: u32 = 960;
const MIN_WINDOW_HEIGHT: u32 = 600;
const MAX_WINDOW_SIZE: u32 = 10_000;
const MAX_PLAN_ROWS: usize = 300;
const MAX_JOURNAL_ROWS: usize = 500;
const OVERVIEW_PAGE: usize = 300;
/// Search results requested from the core per page and rendered per UI page.
const SEARCH_FETCH_STEP: usize = 500;
const SEARCH_UI_PAGE: usize = 300;
/// Two clicks on the same overview row within this interval open the item.
const OVERVIEW_DOUBLE_CLICK: Duration = Duration::from_millis(500);
const SETTINGS_SAVE_DELAY: Duration = Duration::from_millis(400);

#[derive(Clone, Copy, PartialEq, Eq)]
enum JobKind {
    Analyze,
    Execute,
    Undo,
}

enum SearchOutcome {
    Done {
        results: SearchResults,
        stats: IndexStats,
    },
    IndexEmpty {
        stats: IndexStats,
    },
}

enum WorkerEvent {
    PlanDone(Result<SortPlan, CoreError>),
    BatchPlanDone(Result<BatchSortPlan, CoreError>),
    AnalyzeProgress(ScanProgress),
    BatchAnalyzeProgress(BatchPlanProgress),
    Progress(ExecProgress),
    BatchProgress(BatchExecProgress),
    ExecuteDone(Result<OperationRecord, CoreError>),
    BatchExecuteDone(Result<BatchExecutionReport, CoreError>),
    UndoDone(Result<OperationRecord, CoreError>),
    OverviewDone {
        folder_key: String,
        result: Result<OverviewTree, CoreError>,
    },
    SearchStatsDone {
        folder_key: String,
        result: Result<IndexStats, CoreError>,
    },
    SearchIndexProgress {
        folder_key: String,
        progress: IndexProgress,
    },
    SearchIndexDone {
        folder_key: String,
        result: Result<(IndexReport, IndexStats), CoreError>,
    },
    SearchProgress {
        request_id: u64,
        folder_key: String,
        progress: SearchProgress,
    },
    SearchDone {
        request_id: u64,
        folder_key: String,
        result: Result<SearchOutcome, CoreError>,
    },
    DuplicatesProgress {
        request_id: u64,
        folder_key: String,
        progress: DuplicateProgress,
    },
    DuplicatesDone {
        request_id: u64,
        folder_key: String,
        result: Result<DuplicateReport, CoreError>,
    },
}

#[derive(Default)]
struct SettingsErrors {
    include: Option<String>,
    exclude: Option<String>,
    max_size: Option<String>,
    max_text: Option<String>,
    autosort_schedule: Option<String>,
}

enum ConfirmAction {
    Undo {
        op_id: String,
    },
    RemoveFolder {
        path: PathBuf,
    },
    /// Choosing the overwrite policy requires an explicit confirmation.
    SelectPolicy {
        path: PathBuf,
        policy: ConflictPolicy,
    },
    /// Resolving an `ask` conflict with "Overwrite" requires confirmation.
    ResolveOverwrite {
        apply_all: bool,
        batch: bool,
    },
    /// The overwrite policy also confirms at execution start.
    ExecuteOverwrite {
        batch: bool,
    },
}

#[derive(Clone, Copy)]
enum SearchFilterField {
    Extensions,
    DateFrom,
    DateTo,
    MinSize,
    MaxSize,
}

struct AppState {
    paths: DataPaths,
    portable: bool,
    guard: PathGuard,
    config: AppConfig,
    saved_config: AppConfig,
    language: Language,
    selected: Option<PathBuf>,
    plan: Option<Arc<SortPlan>>,
    batch_mode: bool,
    batch_selected: BTreeSet<String>,
    batch_plan: Option<Arc<BatchSortPlan>>,
    job: Option<JobKind>,
    cancel: Option<Arc<AtomicBool>>,
    tx: Sender<WorkerEvent>,
    rx: Receiver<WorkerEvent>,
    progress_done: usize,
    progress_total: usize,
    progress_current: Option<String>,
    result: Option<(String, i32)>,
    // Settings tab
    settings_general: bool,
    settings_errors: SettingsErrors,
    settings_dirty: bool,
    settings_dirty_since: Option<Instant>,
    settings_saved_note: bool,
    settings_save_error: Option<String>,
    autostart_error: Option<String>,
    lang_mismatch: bool,
    // Modal confirmation (undo, remove folder, overwrite)
    confirm: Option<ConfirmAction>,
    /// Transient flag set when the overwrite confirmation at execution start
    /// was accepted; `execute` consumes it and resets it.
    overwrite_confirmed: bool,
    // Journal tab
    journal: Journal,
    operations: Vec<OperationRecord>,
    journal_filter_key: Option<String>,
    journal_selected_id: Option<String>,
    journal_result: Option<(String, i32)>,
    journal_error: Option<String>,
    missing_paths: Vec<PathBuf>,
    // Overview tab (read-only; independent from the blocking job slot)
    overview: Option<OverviewTree>,
    overview_loaded_key: Option<String>,
    overview_loading: bool,
    overview_request_key: Option<String>,
    overview_error: Option<String>,
    overview_expanded_years: BTreeSet<u32>,
    overview_expanded_months: BTreeSet<(u32, u32)>,
    overview_selected_day: Option<DayKey>,
    overview_day: Option<DayContents>,
    overview_type_filter: Option<FileType>,
    overview_day_limit: usize,
    overview_selected_entry: Option<PathBuf>,
    /// Last click on a day row: `(entry path, time)`; two clicks on the same
    /// entry within [`OVERVIEW_DOUBLE_CLICK`] open it (double-click).
    overview_last_click: Option<(PathBuf, Instant)>,
    overview_result: Option<(String, i32)>,
    overview_clipboard: Option<arboard::Clipboard>,
    // Search tab (indexing and searching run independently from the Sort job)
    search_query: String,
    search_mode: SearchMode,
    search_match_mode: MatchMode,
    search_regex: bool,
    search_case_sensitive: bool,
    search_type_index: usize,
    search_extensions_text: String,
    search_date_from_text: String,
    search_date_to_text: String,
    search_min_size_text: String,
    search_max_size_text: String,
    search_stats: Option<IndexStats>,
    search_stats_key: Option<String>,
    search_stats_loading: bool,
    search_stats_request_key: Option<String>,
    search_indexing: bool,
    search_index_key: Option<String>,
    search_index_cancel: Option<Arc<AtomicBool>>,
    search_index_progress: Option<IndexProgress>,
    search_running: bool,
    search_request_id: u64,
    search_request_key: Option<String>,
    search_cancel: Option<Arc<AtomicBool>>,
    search_progress: Option<SearchProgress>,
    search_results: Option<SearchResults>,
    search_last_query: Option<SearchQuery>,
    search_has_run: bool,
    search_display_limit: usize,
    search_selected: Option<PathBuf>,
    search_last_click: Option<(PathBuf, Instant)>,
    search_error: Option<String>,
    search_form_error: Option<String>,
    search_result: Option<(String, i32)>,
    search_clipboard: Option<arboard::Clipboard>,
    search_include_ocr: bool,
    // Duplicates mode of the Search tab (read-only, independent of indexing)
    search_duplicates_mode: bool,
    dup_running: bool,
    dup_request_id: u64,
    dup_request_key: Option<String>,
    dup_cancel: Option<Arc<AtomicBool>>,
    dup_progress: Option<DuplicateProgress>,
    dup_report: Option<DuplicateReport>,
    dup_has_run: bool,
    dup_display_limit: usize,
    dup_selected: Option<PathBuf>,
    dup_last_click: Option<(PathBuf, Instant)>,
    dup_error: Option<String>,
    dup_result: Option<(String, i32)>,
    ocr_availability: OcrAvailability,
}

pub struct Controller {
    state: Rc<RefCell<AppState>>,
    timer: Rc<Timer>,
}

impl Controller {
    pub fn new(portable: bool) -> Self {
        let paths = DataPaths::resolve(portable);
        let guard = PathGuard::new(paths.root.clone());
        let mut notices: Vec<(String, i32)> = Vec::new();
        if let Err(err) = paths.ensure_dirs() {
            notices.push((format!("data directory: {err}"), 3));
        }
        let loaded = load_config(&paths.config_file());
        let config = loaded.config;
        let language = Language::from(config.ui.language);
        let s = Strings::load(language);
        match loaded.notice {
            Some(ConfigNotice::RecoveredFromBackup { .. }) => {
                notices.push((s.text("config_recovered"), 2));
            }
            Some(ConfigNotice::CorruptReset { .. }) => {
                notices.push((s.text("config_corrupt"), 2));
            }
            Some(ConfigNotice::UnsupportedVersion { found }) => {
                notices.push((
                    s.format("config_future", &[("version", &found.to_string())]),
                    2,
                ));
            }
            None => {}
        }
        let journal = Journal::new(&paths);
        match journal.recover_running() {
            Ok(operations) if !operations.is_empty() => {
                notices.push((
                    s.format("startup_recovered", &[("n", &operations.len().to_string())]),
                    2,
                ));
            }
            Ok(_) => {}
            Err(err) => notices.push((format!("journal: {err}"), 3)),
        }
        let folders = saved_folders(&config);
        let selected = config
            .ui
            .last_folder
            .as_ref()
            .and_then(|last| {
                let key = path_key(last);
                folders
                    .iter()
                    .find(|folder| path_key(folder) == key)
                    .cloned()
            })
            .or_else(|| folders.first().cloned());
        let result = if notices.is_empty() {
            None
        } else {
            let kind = if notices.iter().any(|(_, kind)| *kind == 3) {
                3
            } else {
                2
            };
            let text = notices
                .into_iter()
                .map(|(text, _)| text)
                .collect::<Vec<_>>()
                .join(" ");
            Some((text, kind))
        };
        let (tx, rx) = mpsc::channel();
        let saved_config = config.clone();
        let ocr_availability = OcrTool::detect();
        let mut state = AppState {
            paths,
            portable,
            guard,
            config,
            saved_config,
            language,
            selected,
            plan: None,
            batch_mode: false,
            batch_selected: BTreeSet::new(),
            batch_plan: None,
            job: None,
            cancel: None,
            tx,
            rx,
            progress_done: 0,
            progress_total: 0,
            progress_current: None,
            result,
            settings_general: false,
            settings_errors: SettingsErrors::default(),
            settings_dirty: false,
            settings_dirty_since: None,
            settings_saved_note: false,
            settings_save_error: None,
            autostart_error: None,
            lang_mismatch: false,
            confirm: None,
            overwrite_confirmed: false,
            journal,
            operations: Vec::new(),
            journal_filter_key: None,
            journal_selected_id: None,
            journal_result: None,
            journal_error: None,
            missing_paths: missing_path_entries(),
            overview: None,
            overview_loaded_key: None,
            overview_loading: false,
            overview_request_key: None,
            overview_error: None,
            overview_expanded_years: BTreeSet::new(),
            overview_expanded_months: BTreeSet::new(),
            overview_selected_day: None,
            overview_day: None,
            overview_type_filter: None,
            overview_day_limit: OVERVIEW_PAGE,
            overview_selected_entry: None,
            overview_last_click: None,
            overview_result: None,
            overview_clipboard: None,
            search_query: String::new(),
            search_mode: SearchMode::Both,
            search_match_mode: MatchMode::All,
            search_regex: false,
            search_case_sensitive: false,
            search_type_index: 0,
            search_extensions_text: String::new(),
            search_date_from_text: String::new(),
            search_date_to_text: String::new(),
            search_min_size_text: String::new(),
            search_max_size_text: String::new(),
            search_stats: None,
            search_stats_key: None,
            search_stats_loading: false,
            search_stats_request_key: None,
            search_indexing: false,
            search_index_key: None,
            search_index_cancel: None,
            search_index_progress: None,
            search_running: false,
            search_request_id: 0,
            search_request_key: None,
            search_cancel: None,
            search_progress: None,
            search_results: None,
            search_last_query: None,
            search_has_run: false,
            search_display_limit: SEARCH_UI_PAGE,
            search_selected: None,
            search_last_click: None,
            search_error: None,
            search_form_error: None,
            search_result: None,
            search_clipboard: None,
            search_include_ocr: true,
            search_duplicates_mode: false,
            dup_running: false,
            dup_request_id: 0,
            dup_request_key: None,
            dup_cancel: None,
            dup_progress: None,
            dup_report: None,
            dup_has_run: false,
            dup_display_limit: SEARCH_UI_PAGE,
            dup_selected: None,
            dup_last_click: None,
            dup_error: None,
            dup_result: None,
            ocr_availability,
        };
        reload_journal(&mut state);
        update_lang_mismatch(&mut state);
        // Old Sorter versions could sort Program Files; surface those operations
        // and missing PATH entries so the user can undo and restore the files.
        if let Some(op_id) = program_files_operations(&state.operations)
            .first()
            .map(|op| op.id.clone())
        {
            state.journal_selected_id = Some(op_id);
        }
        if let Some((notice, notice_kind)) =
            legacy_and_path_notice(state.language, &state.operations, &state.missing_paths)
        {
            let previous_kind = state.result.as_ref().map(|(_, kind)| *kind).unwrap_or(0);
            let text = match state.result.take() {
                Some((existing, _)) if !existing.is_empty() => format!("{existing} {notice}"),
                _ => notice,
            };
            state.result = Some((text, previous_kind.max(notice_kind)));
        }
        log_event(
            &state,
            LogLevel::Info,
            &format!(
                "sorter {} started: data={} language={:?} log_level={}",
                sorter_core::CORE_VERSION,
                state.paths.root.display(),
                state.language,
                state.config.advanced.log_level
            ),
        );
        match cleanup_old_backups(&state.paths, state.config.advanced.keep_backups_days) {
            Ok(report) => {
                if report.removed_entries > 0 || report.errors > 0 {
                    log_event(
                        &state,
                        if report.errors > 0 {
                            LogLevel::Warn
                        } else {
                            LogLevel::Info
                        },
                        &format!(
                            "backups cleanup: removed={} files={} bytes={} errors={}",
                            report.removed_entries,
                            report.removed_files,
                            report.bytes_freed,
                            report.errors
                        ),
                    );
                }
            }
            Err(err) => log_event(
                &state,
                LogLevel::Warn,
                &format!("backups cleanup failed: {err}"),
            ),
        }
        Self {
            state: Rc::new(RefCell::new(state)),
            timer: Rc::new(Timer::default()),
        }
    }

    pub fn bind(self: &Rc<Self>, app: &AppWindow) {
        {
            let state = self.state.borrow();
            apply_language(app, state.language);
            apply_theme(app, state.config.ui.theme);
            let width = state
                .config
                .ui
                .window
                .width
                .clamp(MIN_WINDOW_WIDTH, MAX_WINDOW_SIZE);
            let height = state
                .config
                .ui
                .window
                .height
                .clamp(MIN_WINDOW_HEIGHT, MAX_WINDOW_SIZE);
            app.window()
                .set_size(slint::LogicalSize::new(width as f32, height as f32));
            if state.config.ui.window.maximized {
                app.window().set_maximized(true);
            }
            sync_settings_text(app, &state);
        }
        self.refresh(app);

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_tab_selected(move |index| {
            if let Some(app) = weak.upgrade() {
                ctrl.switch_tab(&app, index);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_toggle_language(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.toggle_language(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_folder_selected(move |index| {
            if let Some(app) = weak.upgrade() {
                ctrl.select_folder(&app, index.max(0) as usize);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_add_folder(move |path| {
            if let Some(app) = weak.upgrade() {
                ctrl.add_folder(&app, path.as_str());
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_batch_toggle(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.batch_toggle(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_batch_folder_toggled(move |index| {
            if let Some(app) = weak.upgrade() {
                ctrl.batch_folder_toggled(&app, index);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_batch_select_all(move |select| {
            if let Some(app) = weak.upgrade() {
                ctrl.batch_select_all(&app, select);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_policy_selected(move |index| {
            if let Some(app) = weak.upgrade() {
                ctrl.select_policy(&app, index);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_analyze(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.analyze(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_execute(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.execute(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_cancel(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.cancel(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_resolve_conflict(move |choice, apply_all| {
            if let Some(app) = weak.upgrade() {
                ctrl.resolve_conflict(&app, choice, apply_all);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_resolve_path_warning(move |ignore| {
            if let Some(app) = weak.upgrade() {
                ctrl.resolve_path_warning(&app, ignore);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_browse_folder(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.browse_folder(&app);
            }
        });

        // Overview tab
        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_overview_refresh(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.overview_refresh(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_overview_row_clicked(move |index| {
            if let Some(app) = weak.upgrade() {
                ctrl.overview_row_clicked(&app, index);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_overview_crumb_clicked(move |index| {
            if let Some(app) = weak.upgrade() {
                ctrl.overview_crumb_clicked(&app, index);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_overview_type_selected(move |index| {
            if let Some(app) = weak.upgrade() {
                ctrl.overview_type_selected(&app, index);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_overview_entry_clicked(move |index| {
            if let Some(app) = weak.upgrade() {
                ctrl.overview_entry_clicked(&app, index);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_overview_open_folder(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.overview_open_folder(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_overview_open_selected(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.overview_open_selected(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_overview_reveal_selected(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.overview_reveal_selected(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_overview_copy_selected(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.overview_copy_selected(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_overview_load_more(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.overview_load_more(&app);
            }
        });

        // Search tab
        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_search_index(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.search_index(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_search_cancel(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.search_cancel(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_search_run(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.search_run(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_search_clear(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.search_clear(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_search_query_changed(move |text| {
            if let Some(app) = weak.upgrade() {
                ctrl.search_query_changed(&app, text.as_str());
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_search_mode_selected(move |index| {
            if let Some(app) = weak.upgrade() {
                ctrl.search_mode_selected(&app, index);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_search_match_selected(move |index| {
            if let Some(app) = weak.upgrade() {
                ctrl.search_match_selected(&app, index);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_search_regex_toggled(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.search_regex_toggled(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_search_case_toggled(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.search_case_toggled(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_search_ocr_toggled(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.search_ocr_toggled(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_search_type_selected(move |index| {
            if let Some(app) = weak.upgrade() {
                ctrl.search_type_selected(&app, index);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_search_extensions_changed(move |text| {
            if let Some(app) = weak.upgrade() {
                ctrl.search_filter_text_changed(&app, SearchFilterField::Extensions, text.as_str());
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_search_date_from_changed(move |text| {
            if let Some(app) = weak.upgrade() {
                ctrl.search_filter_text_changed(&app, SearchFilterField::DateFrom, text.as_str());
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_search_date_to_changed(move |text| {
            if let Some(app) = weak.upgrade() {
                ctrl.search_filter_text_changed(&app, SearchFilterField::DateTo, text.as_str());
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_search_min_size_changed(move |text| {
            if let Some(app) = weak.upgrade() {
                ctrl.search_filter_text_changed(&app, SearchFilterField::MinSize, text.as_str());
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_search_max_size_changed(move |text| {
            if let Some(app) = weak.upgrade() {
                ctrl.search_filter_text_changed(&app, SearchFilterField::MaxSize, text.as_str());
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_search_load_more(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.search_load_more(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_search_row_clicked(move |index| {
            if let Some(app) = weak.upgrade() {
                ctrl.search_row_clicked(&app, index);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_search_open_selected(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.search_open_selected(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_search_reveal_selected(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.search_reveal_selected(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_search_copy_selected(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.search_copy_selected(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_search_submode_selected(move |index| {
            if let Some(app) = weak.upgrade() {
                ctrl.search_submode_selected(&app, index);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_duplicates_scan(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.duplicates_scan(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_duplicates_load_more(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.duplicates_load_more(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_duplicates_row_clicked(move |index| {
            if let Some(app) = weak.upgrade() {
                ctrl.duplicates_row_clicked(&app, index);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_duplicates_open_selected(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.duplicates_open_selected(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_duplicates_reveal_selected(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.duplicates_reveal_selected(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_duplicates_copy_selected(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.duplicates_copy_selected(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_duplicates_export_csv(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.duplicates_export(&app, true);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_duplicates_export_txt(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.duplicates_export(&app, false);
            }
        });

        // Settings tab
        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_settings_folder_selected(move |index| {
            if let Some(app) = weak.upgrade() {
                ctrl.select_folder(&app, index.max(0) as usize);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_settings_general_selected(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.select_general_settings(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_settings_date_selected(move |index| {
            if let Some(app) = weak.upgrade() {
                ctrl.settings_date_selected(&app, index);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_settings_move_subfolders_toggled(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.settings_move_subfolders_toggled(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_settings_include_changed(move |text| {
            if let Some(app) = weak.upgrade() {
                ctrl.settings_glob_changed(&app, true, text.as_str());
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_settings_exclude_changed(move |text| {
            if let Some(app) = weak.upgrade() {
                ctrl.settings_glob_changed(&app, false, text.as_str());
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_settings_group_toggled(move |include: bool, id: SharedString| {
            if let Some(app) = weak.upgrade() {
                ctrl.settings_group_toggled(&app, include, id.as_str());
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_settings_groups_set(move |include: bool, all: bool| {
            if let Some(app) = weak.upgrade() {
                ctrl.settings_groups_set(&app, include, all);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_settings_index_content_toggled(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.settings_index_content_toggled(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_settings_ocr_toggled(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.settings_ocr_toggled(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_settings_include_ocr_toggled(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.settings_include_ocr_toggled(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_settings_autosort_toggled(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.settings_autosort_toggled(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_settings_autosort_trigger_selected(move |index| {
            if let Some(app) = weak.upgrade() {
                ctrl.settings_autosort_trigger_selected(&app, index);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_settings_autosort_schedule_changed(move |text| {
            if let Some(app) = weak.upgrade() {
                ctrl.settings_autosort_schedule_changed(&app, text.as_str());
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_settings_max_size_changed(move |text| {
            if let Some(app) = weak.upgrade() {
                ctrl.settings_number_changed(&app, true, text.as_str());
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_settings_max_text_changed(move |text| {
            if let Some(app) = weak.upgrade() {
                ctrl.settings_number_changed(&app, false, text.as_str());
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_settings_folder_lang_selected(move |index| {
            if let Some(app) = weak.upgrade() {
                ctrl.settings_folder_lang_selected(&app, index);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_settings_reset(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.settings_reset(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_settings_remove_requested(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.settings_remove_requested(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_language_selected(move |index| {
            if let Some(app) = weak.upgrade() {
                ctrl.language_selected(&app, index);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_theme_selected(move |index| {
            if let Some(app) = weak.upgrade() {
                ctrl.theme_selected(&app, index);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_shortcut_refresh(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.shortcut_refresh(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_shortcut_undo(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.shortcut_undo(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_log_level_selected(move |index| {
            if let Some(app) = weak.upgrade() {
                ctrl.log_level_selected(&app, index);
            }
        });

        // Journal tab
        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_journal_filter_selected(move |index| {
            if let Some(app) = weak.upgrade() {
                ctrl.journal_filter_selected(&app, index);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_journal_refresh(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.journal_refresh(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_journal_selected(move |index| {
            if let Some(app) = weak.upgrade() {
                ctrl.journal_selected(&app, index);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_journal_undo_requested(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.journal_undo_requested(&app);
            }
        });

        // Confirmation overlay
        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_confirm_accept(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.confirm_accept(&app);
            }
        });

        let weak = app.as_weak();
        let ctrl = Rc::clone(self);
        app.on_confirm_dismiss(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.confirm_dismiss(&app);
            }
        });

        // Persist the debounced settings edit and the current window geometry
        // (min-size clamped) before the window closes.
        let state = Rc::clone(&self.state);
        let app_weak = app.as_weak();
        app.window().on_close_requested(move || {
            let size = app_weak.upgrade().map(|app| {
                let scale = app.window().scale_factor().max(0.1);
                let physical = app.window().size();
                let maximized = app.window().is_maximized();
                (
                    (physical.width as f32 / scale).round() as u32,
                    (physical.height as f32 / scale).round() as u32,
                    maximized,
                )
            });
            let mut state = state.borrow_mut();
            flush_settings_save(&mut state);
            let mut changed = false;
            if let Some((width, height, maximized)) = size {
                let window = &mut state.config.ui.window;
                if window.maximized != maximized {
                    window.maximized = maximized;
                    changed = true;
                }
                if !maximized {
                    let width = width.clamp(MIN_WINDOW_WIDTH, MAX_WINDOW_SIZE);
                    let height = height.clamp(MIN_WINDOW_HEIGHT, MAX_WINDOW_SIZE);
                    if window.width != width || window.height != height {
                        window.width = width;
                        window.height = height;
                        changed = true;
                    }
                }
            }
            if changed {
                persist(&mut state);
            }
            slint::CloseRequestResponse::HideWindow
        });
    }

    fn refresh(&self, app: &AppWindow) {
        refresh_all(app, &self.state.borrow());
    }

    fn switch_tab(&self, app: &AppWindow, index: i32) {
        let worker_spawned = {
            let mut state = self.state.borrow_mut();
            flush_settings_save(&mut state);
            app.set_active_tab(index);
            app.set_folders_open(false);
            app.set_search_type_open(false);
            if index == 4 {
                reload_journal(&mut state);
            }
            let overview_spawned = if index == 1 {
                spawn_overview_refresh(&mut state, false)
            } else {
                false
            };
            let search_spawned = if index == 2 {
                spawn_search_stats(&mut state, false)
            } else {
                false
            };
            overview_spawned || search_spawned
        };
        self.refresh(app);
        if worker_spawned {
            self.start_timer(app);
        }
    }

    fn toggle_language(&self, app: &AppWindow) {
        let language = {
            let mut state = self.state.borrow_mut();
            let next = state.language.toggled();
            state.language = next;
            state.config.ui.language = UiLanguage::from(next);
            persist(&mut state);
            next
        };
        apply_language(app, language);
        self.refresh(app);
    }

    fn language_selected(&self, app: &AppWindow, index: i32) {
        let next = if index == 1 {
            Language::En
        } else {
            Language::Ru
        };
        {
            let mut state = self.state.borrow_mut();
            if state.language == next {
                return;
            }
            state.language = next;
            state.config.ui.language = UiLanguage::from(next);
            flush_settings_save(&mut state);
            persist(&mut state);
        }
        apply_language(app, next);
        self.refresh(app);
    }

    fn theme_selected(&self, app: &AppWindow, index: i32) {
        let theme = theme_from_index(index);
        {
            let mut state = self.state.borrow_mut();
            if state.config.ui.theme != theme {
                state.config.ui.theme = theme;
                log_event(
                    &state,
                    LogLevel::Info,
                    &format!("theme changed to {}", theme_name(theme)),
                );
                persist(&mut state);
            }
        }
        apply_theme(app, theme);
        self.refresh(app);
    }

    fn shortcut_refresh(&self, app: &AppWindow) {
        match app.get_active_tab() {
            0 => {
                if app.get_can_analyze() {
                    self.analyze(app);
                }
            }
            1 => {
                if app.get_overview_can_refresh() {
                    self.overview_refresh(app);
                }
            }
            2 => {
                if app.get_search_mode_duplicates() {
                    if app.get_duplicates_can_scan() {
                        self.duplicates_scan(app);
                    }
                } else if app.get_search_can_index() {
                    self.search_index(app);
                }
            }
            4 => self.journal_refresh(app),
            _ => {}
        }
    }

    fn shortcut_undo(&self, app: &AppWindow) {
        {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
            flush_settings_save(&mut state);
            reload_journal(&mut state);
            let undoable = state
                .operations
                .iter()
                .find(|op| {
                    undo_block_reason(op).is_none()
                        && op.items.iter().any(|item| {
                            item.state == ItemState::Moved
                                || (item.state == ItemState::Undone
                                    && item
                                        .attachments
                                        .iter()
                                        .any(|attachment| attachment.state == ItemState::Moved))
                        })
                })
                .map(|op| op.id.clone());
            let Some(id) = undoable else {
                return;
            };
            state.journal_selected_id = Some(id);
            state.journal_result = None;
        }
        // Reuses the journal confirmation flow (writes the same audit log and
        // never undoes without an explicit confirmation).
        self.journal_undo_requested(app);
    }

    fn log_level_selected(&self, app: &AppWindow, index: i32) {
        {
            let mut state = self.state.borrow_mut();
            let level = match index {
                0 => "error",
                1 => "warn",
                2 => "info",
                _ => "debug",
            };
            if state.config.advanced.log_level == level {
                return;
            }
            state.config.advanced.log_level = level.to_owned();
            persist(&mut state);
            // Record the change at Info; switching to warn/error hides it,
            // which is expected for the selected level.
            log_event(
                &state,
                LogLevel::Info,
                &format!("log level changed to {level}"),
            );
        }
        self.refresh(app);
    }

    fn select_folder(&self, app: &AppWindow, index: usize) {
        let worker_spawned = {
            let mut state = self.state.borrow_mut();
            flush_settings_save(&mut state);
            let folders = saved_folders(&state.config);
            let Some(path) = folders.get(index).cloned() else {
                return;
            };
            app.set_folders_open(false);
            app.set_search_type_open(false);
            state.settings_general = false;
            let same = state
                .selected
                .as_ref()
                .is_some_and(|current| path_key(current) == path_key(&path));
            if !same {
                state.selected = Some(path.clone());
                state.plan = None;
                state.result = None;
                state.progress_done = 0;
                state.progress_total = 0;
                state.progress_current = None;
                state.config.ui.last_folder = Some(path);
                persist(&mut state);
                reset_overview_state(&mut state);
                reset_search_state(&mut state);
            }
            state.settings_errors = SettingsErrors::default();
            state.settings_saved_note = false;
            state.settings_save_error = None;
            state.journal_result = None;
            update_lang_mismatch(&mut state);
            match app.get_active_tab() {
                1 => spawn_overview_refresh(&mut state, false),
                2 => spawn_search_stats(&mut state, false),
                _ => false,
            }
        };
        sync_settings_text(app, &self.state.borrow());
        self.refresh(app);
        if worker_spawned {
            self.start_timer(app);
        }
    }

    fn select_general_settings(&self, app: &AppWindow) {
        {
            let mut state = self.state.borrow_mut();
            flush_settings_save(&mut state);
            state.settings_general = true;
            state.settings_errors = SettingsErrors::default();
            state.settings_saved_note = false;
            state.settings_save_error = None;
        }
        self.refresh(app);
    }

    fn add_folder(&self, app: &AppWindow, path_text: &str) {
        let worker_spawned = {
            let mut state = self.state.borrow_mut();
            flush_settings_save(&mut state);
            let s = Strings::load(state.language);
            let trimmed = path_text.trim();
            if trimmed.is_empty() {
                state.result = Some((s.format("error_add_folder", &[("msg", "empty path")]), 3));
            } else {
                let path = normalize_path(Path::new(trimmed));
                if !path.is_dir() {
                    let text = s.format(
                        "error_not_directory",
                        &[("path", &path.display().to_string())],
                    );
                    state.result = Some((text, 3));
                } else {
                    state.config.ensure_folder(&path);
                    state.selected = Some(path.clone());
                    state.settings_general = false;
                    state.settings_errors = SettingsErrors::default();
                    state.settings_saved_note = false;
                    state.settings_save_error = None;
                    state.plan = None;
                    if state.batch_mode {
                        state.batch_selected.insert(path_key(&path));
                        state.batch_plan = None;
                    }
                    state.result = None;
                    state.progress_done = 0;
                    state.progress_total = 0;
                    state.progress_current = None;
                    state.config.ui.last_folder = Some(path);
                    update_lang_mismatch(&mut state);
                    persist(&mut state);
                    app.set_new_folder_path(SharedString::default());
                    reset_overview_state(&mut state);
                    reset_search_state(&mut state);
                }
            }
            match app.get_active_tab() {
                1 => spawn_overview_refresh(&mut state, false),
                2 => spawn_search_stats(&mut state, false),
                _ => false,
            }
        };
        sync_settings_text(app, &self.state.borrow());
        self.refresh(app);
        if worker_spawned {
            self.start_timer(app);
        }
    }

    fn select_policy(&self, app: &AppWindow, index: i32) {
        {
            let mut state = self.state.borrow_mut();
            if state.batch_mode {
                return;
            }
            let Some(path) = state.selected.clone() else {
                return;
            };
            let policy = policy_from_index(index);
            let current = state
                .config
                .folder(&path)
                .map(|settings| settings.conflict_policy)
                .unwrap_or_default();
            if current == policy {
                return;
            }
            if policy == ConflictPolicy::Overwrite {
                let s = Strings::load(state.language);
                show_confirm(
                    app,
                    &s.text("confirm_overwrite_title"),
                    &s.text("confirm_overwrite_policy_message"),
                    &s.text("confirm_overwrite_ok"),
                    &s.text("confirm_cancel"),
                );
                state.confirm = Some(ConfirmAction::SelectPolicy { path, policy });
            } else {
                apply_policy_choice(&mut state, &path, policy);
            }
        }
        self.refresh(app);
    }

    fn analyze(&self, app: &AppWindow) {
        let batch = self.state.borrow().batch_mode;
        if batch {
            self.analyze_batch(app);
        } else {
            self.analyze_single(app);
        }
    }

    fn analyze_single(&self, app: &AppWindow) {
        let spawned = {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
            flush_settings_save(&mut state);
            let Some(path) = state.selected.clone() else {
                return;
            };
            let settings = state
                .config
                .folder(&path)
                .cloned()
                .unwrap_or_else(|| FolderSettings::new(&path));
            let s = Strings::load(state.language);
            if let Err(block) = state.guard.check(&path) {
                let text = format!(
                    "{}{}",
                    s.get("sort_status_blocked"),
                    block_reason_label(&s, block.reason())
                );
                state.result = Some((text, 3));
                drop(state);
                self.refresh(app);
                return;
            }
            if !path.is_dir() {
                state.result = Some((s.text("sort_status_missing"), 3));
                drop(state);
                self.refresh(app);
                return;
            }
            log_event(
                &state,
                LogLevel::Info,
                &format!("sort analyze started: folder={}", path.display()),
            );
            let tx = state.tx.clone();
            let guard = state.guard.clone();
            let cancel = Arc::new(AtomicBool::new(false));
            state.job = Some(JobKind::Analyze);
            state.cancel = Some(Arc::clone(&cancel));
            state.plan = None;
            state.batch_plan = None;
            state.result = None;
            state.progress_done = 0;
            state.progress_total = 0;
            state.progress_current = None;
            std::thread::spawn(move || {
                let result =
                    build_plan_with_progress(&path, &settings, &guard, &cancel, &mut |event| {
                        let _ = tx.send(WorkerEvent::AnalyzeProgress(event));
                    });
                let _ = tx.send(WorkerEvent::PlanDone(result));
            });
            true
        };
        if spawned {
            self.start_timer(app);
            self.refresh(app);
        }
    }

    fn analyze_batch(&self, app: &AppWindow) {
        let spawned = {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
            flush_settings_save(&mut state);
            let folders = selected_batch_folders(&state);
            let s = Strings::load(state.language);
            if folders.is_empty() {
                state.result = Some((s.text("sort_batch_no_folders"), 2));
                drop(state);
                self.refresh(app);
                return;
            }
            log_event(
                &state,
                LogLevel::Info,
                &format!("batch sort analyze started: folders={}", folders.len()),
            );
            let tx = state.tx.clone();
            let guard = state.guard.clone();
            let config = state.config.clone();
            let cancel = Arc::new(AtomicBool::new(false));
            state.job = Some(JobKind::Analyze);
            state.cancel = Some(Arc::clone(&cancel));
            state.plan = None;
            state.batch_plan = None;
            state.result = None;
            state.progress_done = 0;
            state.progress_total = 0;
            state.progress_current = None;
            std::thread::spawn(move || {
                let result = build_batch_plan_with_progress(
                    &folders,
                    &config,
                    &guard,
                    &cancel,
                    &mut |event| {
                        let _ = tx.send(WorkerEvent::BatchAnalyzeProgress(event));
                    },
                );
                let _ = tx.send(WorkerEvent::BatchPlanDone(result));
            });
            true
        };
        if spawned {
            self.start_timer(app);
            self.refresh(app);
        }
    }

    fn execute(&self, app: &AppWindow) {
        let batch = self.state.borrow().batch_mode;
        if batch {
            self.execute_batch(app);
        } else {
            self.execute_single(app);
        }
    }

    fn execute_single(&self, app: &AppWindow) {
        let spawned = {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
            flush_settings_save(&mut state);
            let Some(plan) = state.plan.clone() else {
                return;
            };
            let pending = plan.pending_conflicts();
            if pending > 0 {
                let s = Strings::load(state.language);
                state.result = Some((
                    s.format("error_unresolved", &[("n", &pending.to_string())]),
                    3,
                ));
                drop(state);
                self.refresh(app);
                return;
            }
            if plan.summary().to_move == 0 {
                return;
            }
            if plan.policy == ConflictPolicy::Overwrite && !state.overwrite_confirmed {
                let overwrites = plan
                    .items
                    .iter()
                    .filter(|item| item.resolution == Resolution::Overwrite)
                    .count();
                if overwrites > 0 {
                    let s = Strings::load(state.language);
                    let message = s.format(
                        "confirm_overwrite_execute_message",
                        &[("n", &overwrites.to_string())],
                    );
                    show_confirm(
                        app,
                        &s.text("confirm_overwrite_title"),
                        &message,
                        &s.text("confirm_overwrite_ok"),
                        &s.text("confirm_cancel"),
                    );
                    state.confirm = Some(ConfirmAction::ExecuteOverwrite { batch: false });
                    return;
                }
            }
            state.overwrite_confirmed = false;
            log_event(
                &state,
                LogLevel::Info,
                &format!(
                    "sort execute started: folder={} items={} to_move={}",
                    plan.parent.display(),
                    plan.items.len(),
                    plan.summary().to_move
                ),
            );
            let tx = state.tx.clone();
            let paths = state.paths.clone();
            let cancel = Arc::new(AtomicBool::new(false));
            state.job = Some(JobKind::Execute);
            state.batch_plan = None;
            state.cancel = Some(Arc::clone(&cancel));
            state.result = None;
            state.progress_done = 0;
            state.progress_total = plan.items.len();
            state.progress_current = None;
            std::thread::spawn(move || {
                let mut progress = |event: ExecProgress| {
                    let _ = tx.send(WorkerEvent::Progress(event));
                };
                let result = execute_plan(&plan, &paths, &cancel, &mut progress);
                let _ = tx.send(WorkerEvent::ExecuteDone(result));
            });
            true
        };
        if spawned {
            self.start_timer(app);
            self.refresh(app);
        }
    }

    fn execute_batch(&self, app: &AppWindow) {
        let spawned = {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
            flush_settings_save(&mut state);
            let Some(batch_plan) = state.batch_plan.clone() else {
                return;
            };
            let pending = batch_plan.pending_conflicts();
            if pending > 0 {
                let s = Strings::load(state.language);
                state.result = Some((
                    s.format("error_unresolved", &[("n", &pending.to_string())]),
                    3,
                ));
                drop(state);
                self.refresh(app);
                return;
            }
            if batch_plan.summary().to_move == 0 {
                return;
            }
            let overwrites = batch_overwrite_count(&batch_plan);
            if overwrites > 0 && !state.overwrite_confirmed {
                let s = Strings::load(state.language);
                let message = s.format(
                    "confirm_overwrite_batch_execute_message",
                    &[("n", &overwrites.to_string())],
                );
                show_confirm(
                    app,
                    &s.text("confirm_overwrite_title"),
                    &message,
                    &s.text("confirm_overwrite_ok"),
                    &s.text("confirm_cancel"),
                );
                state.confirm = Some(ConfirmAction::ExecuteOverwrite { batch: true });
                return;
            }
            state.overwrite_confirmed = false;
            log_event(
                &state,
                LogLevel::Info,
                &format!(
                    "batch sort execute started: folders={} to_move={}",
                    batch_plan.entries.len(),
                    batch_plan.summary().to_move
                ),
            );
            let tx = state.tx.clone();
            let paths = state.paths.clone();
            let guard = state.guard.clone();
            let cancel = Arc::new(AtomicBool::new(false));
            state.job = Some(JobKind::Execute);
            state.cancel = Some(Arc::clone(&cancel));
            state.result = None;
            state.progress_done = 0;
            state.progress_total = batch_plan.execution_item_total();
            state.progress_current = None;
            std::thread::spawn(move || {
                let progress_tx = tx.clone();
                let mut progress = |event: BatchExecProgress| {
                    let _ = progress_tx.send(WorkerEvent::BatchProgress(event));
                };
                let result =
                    execute_batch_plan(&batch_plan, &paths, &guard, &cancel, &mut progress);
                let _ = tx.send(WorkerEvent::BatchExecuteDone(result));
            });
            true
        };
        if spawned {
            self.start_timer(app);
            self.refresh(app);
        }
    }

    fn batch_toggle(&self, app: &AppWindow) {
        {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
            state.batch_mode = !state.batch_mode;
            if state.batch_mode {
                let keys: BTreeSet<String> = saved_folders(&state.config)
                    .iter()
                    .map(|p| path_key(p))
                    .collect();
                state.batch_selected.retain(|key| keys.contains(key));
                if state.batch_selected.is_empty() {
                    if let Some(path) = &state.selected {
                        let key = path_key(path);
                        if keys.contains(&key) {
                            state.batch_selected.insert(key);
                        }
                    }
                }
                app.set_folders_open(false);
            }
            state.result = None;
        }
        self.refresh(app);
    }

    fn batch_folder_toggled(&self, app: &AppWindow, index: i32) {
        {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() || !state.batch_mode || index < 0 {
                return;
            }
            let folders = saved_folders(&state.config);
            let Some(path) = folders.get(index as usize).cloned() else {
                return;
            };
            let key = path_key(&path);
            if !state.batch_selected.remove(&key) {
                state.batch_selected.insert(key);
            }
            if state.batch_plan.take().is_some() {
                let s = Strings::load(state.language);
                state.result = Some((s.text("sort_batch_changed"), 2));
            } else {
                state.result = None;
            }
        }
        self.refresh(app);
    }

    fn batch_select_all(&self, app: &AppWindow, select: bool) {
        {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() || !state.batch_mode {
                return;
            }
            let next: BTreeSet<String> = if select {
                saved_folders(&state.config)
                    .iter()
                    .map(|p| path_key(p))
                    .collect()
            } else {
                BTreeSet::new()
            };
            if next == state.batch_selected {
                return;
            }
            state.batch_selected = next;
            if state.batch_plan.take().is_some() {
                let s = Strings::load(state.language);
                state.result = Some((s.text("sort_batch_changed"), 2));
            } else {
                state.result = None;
            }
        }
        self.refresh(app);
    }

    fn cancel(&self, app: &AppWindow) {
        {
            let state = self.state.borrow();
            if let Some(flag) = &state.cancel {
                flag.store(true, Ordering::Relaxed);
            }
        }
        self.refresh(app);
    }

    fn resolve_conflict(&self, app: &AppWindow, choice: i32, apply_to_all: bool) {
        {
            let mut state = self.state.borrow_mut();
            let conflict_choice = choice_from_index(choice);
            if state.batch_mode {
                let Some(plan) = state.batch_plan.clone() else {
                    return;
                };
                let updated = (*plan).clone();
                let Some((folder_index, item_index)) = updated.first_pending_conflict() else {
                    return;
                };
                if conflict_choice == ConflictChoice::Overwrite {
                    let s = Strings::load(state.language);
                    let pending = updated.pending_conflicts();
                    let target = updated.entries[folder_index]
                        .result
                        .as_ref()
                        .map(|folder_plan| folder_plan.items[item_index].target.clone())
                        .unwrap_or_default();
                    let message = if apply_to_all && pending > 1 {
                        s.format(
                            "confirm_overwrite_all_message",
                            &[("n", &pending.to_string())],
                        )
                    } else {
                        s.format(
                            "confirm_overwrite_conflict_message",
                            &[("target", &target.to_string_lossy())],
                        )
                    };
                    show_confirm(
                        app,
                        &s.text("confirm_overwrite_title"),
                        &message,
                        &s.text("confirm_overwrite_ok"),
                        &s.text("confirm_cancel"),
                    );
                    state.confirm = Some(ConfirmAction::ResolveOverwrite {
                        apply_all: apply_to_all,
                        batch: true,
                    });
                } else {
                    apply_batch_conflict_choice(&mut state, conflict_choice, apply_to_all);
                }
            } else {
                let Some(plan) = state.plan.clone() else {
                    return;
                };
                let updated = (*plan).clone();
                let Some(index) = updated
                    .items
                    .iter()
                    .position(|item| item.resolution == Resolution::Pending)
                else {
                    return;
                };
                if conflict_choice == ConflictChoice::Overwrite {
                    let s = Strings::load(state.language);
                    let pending = updated.pending_conflicts();
                    let message = if apply_to_all && pending > 1 {
                        s.format(
                            "confirm_overwrite_all_message",
                            &[("n", &pending.to_string())],
                        )
                    } else {
                        s.format(
                            "confirm_overwrite_conflict_message",
                            &[("target", &updated.items[index].target.to_string_lossy())],
                        )
                    };
                    show_confirm(
                        app,
                        &s.text("confirm_overwrite_title"),
                        &message,
                        &s.text("confirm_overwrite_ok"),
                        &s.text("confirm_cancel"),
                    );
                    state.confirm = Some(ConfirmAction::ResolveOverwrite {
                        apply_all: apply_to_all,
                        batch: false,
                    });
                } else {
                    apply_conflict_choice(&mut state, conflict_choice, apply_to_all);
                }
            }
        }
        self.refresh(app);
    }

    fn resolve_path_warning(&self, app: &AppWindow, ignore: bool) {
        {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
            if state.batch_mode {
                let Some(plan) = state.batch_plan.clone() else {
                    return;
                };
                let mut updated = (*plan).clone();
                updated.resolve_path_warning(ignore);
                state.batch_plan = Some(Arc::new(updated));
                state.result = None;
            } else {
                let Some(plan) = state.plan.clone() else {
                    return;
                };
                let mut updated = (*plan).clone();
                updated.resolve_path_warning(ignore);
                state.plan = Some(Arc::new(updated));
                state.result = None;
            }
        }
        self.refresh(app);
    }

    fn browse_folder(&self, app: &AppWindow) {
        let (title, initial) = {
            let state = self.state.borrow();
            if state.job.is_some() {
                return;
            }
            let s = Strings::load(state.language);
            let typed = app.get_new_folder_path();
            let typed_path = normalize_path(Path::new(typed.trim()));
            let initial = if !typed.trim().is_empty() && typed_path.is_dir() {
                Some(typed_path)
            } else {
                state.selected.clone().filter(|path| path.is_dir())
            };
            (s.text("browse_folder_title"), initial)
        };
        match pick_folder(&title, initial.as_deref()) {
            PickFolderOutcome::Selected(path) => {
                let text = path.to_string_lossy().into_owned();
                app.set_new_folder_path(SharedString::from(text));
            }
            PickFolderOutcome::Cancelled => {}
            PickFolderOutcome::Unavailable(message) => {
                {
                    let mut state = self.state.borrow_mut();
                    let s = Strings::load(state.language);
                    state.result = Some((s.format("error_pick_folder", &[("msg", &message)]), 2));
                }
                self.refresh(app);
            }
        }
    }

    // ----- Overview tab -------------------------------------------------

    fn overview_refresh(&self, app: &AppWindow) {
        let spawned = {
            let mut state = self.state.borrow_mut();
            spawn_overview_refresh(&mut state, true)
        };
        self.refresh(app);
        if spawned {
            self.start_timer(app);
        }
    }

    fn overview_row_clicked(&self, app: &AppWindow, index: i32) {
        {
            let mut state = self.state.borrow_mut();
            let nodes = match state.overview.as_ref() {
                Some(tree) => flatten_overview(
                    tree,
                    &state.overview_expanded_years,
                    &state.overview_expanded_months,
                ),
                None => return,
            };
            let Some(node) = nodes.get(index.max(0) as usize).copied() else {
                return;
            };
            match node {
                OverviewNodeRef::Year(year) => {
                    if !state.overview_expanded_years.remove(&year) {
                        state.overview_expanded_years.insert(year);
                    }
                }
                OverviewNodeRef::Month(year, month) => {
                    let key = (year, month);
                    if !state.overview_expanded_months.remove(&key) {
                        state.overview_expanded_months.insert(key);
                    }
                }
                OverviewNodeRef::Day(year, month, day) => {
                    select_overview_day(&mut state, (year, month, day));
                }
            }
        }
        self.refresh(app);
    }

    fn overview_crumb_clicked(&self, app: &AppWindow, index: i32) {
        {
            let mut state = self.state.borrow_mut();
            let Some((year, month, _day)) = state.overview_selected_day else {
                return;
            };
            let target = match state.overview.as_ref() {
                Some(tree) => match index {
                    0 => tree.newest_day_in_year(year),
                    1 => tree.newest_day_in_month(year, month),
                    _ => None,
                },
                None => None,
            };
            if let Some(key) = target {
                select_overview_day(&mut state, key);
            }
        }
        self.refresh(app);
    }

    fn overview_type_selected(&self, app: &AppWindow, index: i32) {
        {
            let mut state = self.state.borrow_mut();
            let Some(options) = state.overview_day.as_ref().map(|day| {
                let mut options: Vec<Option<FileType>> = vec![None];
                options.extend(day.type_counts().into_iter().map(|(ty, _)| Some(ty)));
                options
            }) else {
                return;
            };
            let Some(filter) = options.get(index.max(0) as usize).copied() else {
                return;
            };
            if state.overview_type_filter == filter {
                return;
            }
            state.overview_type_filter = filter;
            state.overview_day_limit = OVERVIEW_PAGE;
            state.overview_selected_entry = None;
            state.overview_last_click = None;
            state.overview_result = None;
        }
        self.refresh(app);
    }

    fn overview_entry_clicked(&self, app: &AppWindow, index: i32) {
        // Slint rebuilds row items when the selection changes, which resets
        // its built-in click counter between the two clicks of a double
        // click. Detect the double click here instead: the second click on
        // the same entry within the interval opens it.
        let open_entry = {
            let mut state = self.state.borrow_mut();
            let Some(entry) = overview_entry_at(&state, index) else {
                return;
            };
            let now = Instant::now();
            let is_double = is_double_click(
                state.overview_last_click.as_ref(),
                &entry.path,
                now,
                OVERVIEW_DOUBLE_CLICK,
            );
            state.overview_selected_entry = Some(entry.path.clone());
            state.overview_result = None;
            if is_double {
                state.overview_last_click = None;
                Some(entry)
            } else {
                state.overview_last_click = Some((entry.path.clone(), now));
                None
            }
        };
        if let Some(entry) = open_entry {
            let outcome = open_path(&entry.path);
            self.set_overview_outcome(app, outcome, "overview_open_failed");
        } else {
            self.refresh(app);
        }
    }

    fn overview_open_folder(&self, app: &AppWindow) {
        let path = {
            let state = self.state.borrow();
            state.overview_day.as_ref().map(|day| day.path.clone())
        };
        let Some(path) = path else {
            return;
        };
        let outcome = open_path(&path);
        self.set_overview_outcome(app, outcome, "overview_open_failed");
    }

    fn overview_open_selected(&self, app: &AppWindow) {
        let entry = {
            let state = self.state.borrow();
            selected_overview_entry(&state)
        };
        let Some(entry) = entry else {
            return;
        };
        let outcome = open_path(&entry.path);
        self.set_overview_outcome(app, outcome, "overview_open_failed");
    }

    fn overview_reveal_selected(&self, app: &AppWindow) {
        let entry = {
            let state = self.state.borrow();
            selected_overview_entry(&state)
        };
        let Some(entry) = entry else {
            return;
        };
        let outcome = reveal_in_folder(&entry.path);
        self.set_overview_outcome(app, outcome, "overview_reveal_failed");
    }

    fn overview_copy_selected(&self, app: &AppWindow) {
        let path = {
            let state = self.state.borrow();
            selected_overview_entry(&state).map(|entry| entry.path.to_string_lossy().into_owned())
        };
        let Some(path) = path else {
            return;
        };
        let outcome = {
            let mut state = self.state.borrow_mut();
            copy_to_clipboard(&mut state.overview_clipboard, &path)
        };
        {
            let mut state = self.state.borrow_mut();
            let s = Strings::load(state.language);
            state.overview_result = Some(match outcome {
                Ok(()) => (s.text("overview_copied"), 1),
                Err(message) => (s.format("overview_copy_failed", &[("msg", &message)]), 3),
            });
        }
        self.refresh(app);
    }

    fn overview_load_more(&self, app: &AppWindow) {
        {
            let mut state = self.state.borrow_mut();
            state.overview_day_limit = state.overview_day_limit.saturating_add(OVERVIEW_PAGE);
            state.overview_last_click = None;
        }
        self.refresh(app);
    }

    fn set_overview_outcome(&self, app: &AppWindow, outcome: Result<(), String>, error_key: &str) {
        {
            let mut state = self.state.borrow_mut();
            let s = Strings::load(state.language);
            state.overview_result = match outcome {
                Ok(()) => None,
                Err(message) => Some((s.format(error_key, &[("msg", &message)]), 3)),
            };
        }
        self.refresh(app);
    }

    // ----- Search tab ---------------------------------------------------

    fn search_index(&self, app: &AppWindow) {
        let spawned = {
            let mut state = self.state.borrow_mut();
            flush_settings_save(&mut state);
            spawn_search_index(&mut state)
        };
        app.set_folders_open(false);
        app.set_search_type_open(false);
        if spawned {
            self.start_timer(app);
        }
        self.refresh(app);
    }

    fn search_cancel(&self, app: &AppWindow) {
        {
            let state = self.state.borrow();
            if let Some(flag) = &state.search_index_cancel {
                flag.store(true, Ordering::Relaxed);
            }
            if let Some(flag) = &state.search_cancel {
                flag.store(true, Ordering::Relaxed);
            }
            if let Some(flag) = &state.dup_cancel {
                flag.store(true, Ordering::Relaxed);
            }
        }
        self.refresh(app);
    }

    fn search_submode_selected(&self, app: &AppWindow, index: i32) {
        {
            let mut state = self.state.borrow_mut();
            if state.search_indexing || state.search_running || state.dup_running {
                return;
            }
            let next = index == 1;
            if state.search_duplicates_mode == next {
                return;
            }
            state.search_duplicates_mode = next;
        }
        app.set_folders_open(false);
        app.set_search_type_open(false);
        self.refresh(app);
    }

    fn duplicates_scan(&self, app: &AppWindow) {
        let spawned = {
            let mut state = self.state.borrow_mut();
            flush_settings_save(&mut state);
            spawn_duplicates(&mut state)
        };
        app.set_folders_open(false);
        app.set_search_type_open(false);
        if spawned {
            self.start_timer(app);
        }
        self.refresh(app);
    }

    fn duplicates_load_more(&self, app: &AppWindow) {
        {
            let mut state = self.state.borrow_mut();
            if state.search_indexing || state.search_running || state.dup_running {
                return;
            }
            let Some(report) = state.dup_report.as_ref() else {
                return;
            };
            let total: usize = report
                .groups
                .iter()
                .map(|group| 1 + group.files.len())
                .sum();
            let shown = state.dup_display_limit.min(total);
            if shown < total {
                state.dup_display_limit = (shown + SEARCH_UI_PAGE).min(total);
                state.dup_last_click = None;
            } else {
                return;
            }
        }
        self.refresh(app);
    }

    fn duplicates_row_clicked(&self, app: &AppWindow, index: i32) {
        let open_entry = {
            let mut state = self.state.borrow_mut();
            let Some(path) = state
                .dup_report
                .as_ref()
                .and_then(|report| duplicate_file_at(report, index.max(0) as usize))
            else {
                return;
            };
            let now = Instant::now();
            let is_double = is_double_click(
                state.dup_last_click.as_ref(),
                &path,
                now,
                OVERVIEW_DOUBLE_CLICK,
            );
            state.dup_selected = Some(path.clone());
            state.dup_result = None;
            if is_double {
                state.dup_last_click = None;
                Some(path)
            } else {
                state.dup_last_click = Some((path, now));
                None
            }
        };
        if let Some(path) = open_entry {
            let outcome = open_path(&path);
            self.set_duplicates_outcome(app, outcome, "overview_open_failed");
        } else {
            self.refresh(app);
        }
    }

    fn duplicates_open_selected(&self, app: &AppWindow) {
        let path = {
            let state = self.state.borrow();
            selected_duplicate_path(&state)
        };
        let Some(path) = path else {
            return;
        };
        let outcome = open_path(&path);
        self.set_duplicates_outcome(app, outcome, "overview_open_failed");
    }

    fn duplicates_reveal_selected(&self, app: &AppWindow) {
        let path = {
            let state = self.state.borrow();
            selected_duplicate_path(&state)
        };
        let Some(path) = path else {
            return;
        };
        let outcome = reveal_in_folder(&path);
        self.set_duplicates_outcome(app, outcome, "overview_reveal_failed");
    }

    fn duplicates_copy_selected(&self, app: &AppWindow) {
        let path = {
            let state = self.state.borrow();
            selected_duplicate_path(&state).map(|path| path.to_string_lossy().into_owned())
        };
        let Some(path) = path else {
            return;
        };
        let outcome = {
            let mut state = self.state.borrow_mut();
            copy_to_clipboard(&mut state.search_clipboard, &path)
        };
        {
            let mut state = self.state.borrow_mut();
            let s = Strings::load(state.language);
            state.dup_result = Some(match outcome {
                Ok(()) => (s.text("overview_copied"), 1),
                Err(message) => (s.format("overview_copy_failed", &[("msg", &message)]), 3),
            });
        }
        self.refresh(app);
    }

    fn duplicates_export(&self, app: &AppWindow, csv: bool) {
        let (report, title, start) = {
            let state = self.state.borrow();
            let Some(report) = state
                .dup_report
                .as_ref()
                .filter(|report| !report.groups.is_empty())
                .cloned()
            else {
                return;
            };
            let s = Strings::load(state.language);
            (
                report,
                s.text("dup_export_pick_title"),
                state.selected.clone(),
            )
        };
        let folder = match pick_folder(&title, start.as_deref()) {
            PickFolderOutcome::Selected(path) => path,
            PickFolderOutcome::Cancelled => return,
            PickFolderOutcome::Unavailable(message) => {
                {
                    let mut state = self.state.borrow_mut();
                    let s = Strings::load(state.language);
                    state.dup_result =
                        Some((s.format("dup_export_unavailable", &[("msg", &message)]), 3));
                }
                self.refresh(app);
                return;
            }
        };
        let extension = if csv { "csv" } else { "txt" };
        let content = if csv {
            format!("\u{feff}{}", report.to_csv())
        } else {
            format!("\u{feff}{}", report.to_txt())
        };
        let outcome = write_report_file(&folder, extension, &content, Local::now());
        {
            let mut state = self.state.borrow_mut();
            let s = Strings::load(state.language);
            state.dup_result = Some(match outcome {
                Ok(path) => (
                    s.format("dup_export_done", &[("path", &path.to_string_lossy())]),
                    1,
                ),
                Err(message) => (s.format("dup_export_failed", &[("msg", &message)]), 3),
            });
        }
        self.refresh(app);
    }

    fn set_duplicates_outcome(
        &self,
        app: &AppWindow,
        outcome: Result<(), String>,
        error_key: &str,
    ) {
        {
            let mut state = self.state.borrow_mut();
            let s = Strings::load(state.language);
            state.dup_result = match outcome {
                Ok(()) => None,
                Err(message) => Some((s.format(error_key, &[("msg", &message)]), 3)),
            };
        }
        self.refresh(app);
    }

    fn search_run(&self, app: &AppWindow) {
        let spawned = {
            let mut state = self.state.borrow_mut();
            spawn_search_from_form(&mut state)
        };
        app.set_search_type_open(false);
        if spawned {
            self.start_timer(app);
        }
        self.refresh(app);
    }

    fn search_clear(&self, app: &AppWindow) {
        {
            let mut state = self.state.borrow_mut();
            if state.search_indexing || state.search_running {
                return;
            }
            state.search_query.clear();
            state.search_type_index = 0;
            state.search_extensions_text.clear();
            state.search_date_from_text.clear();
            state.search_date_to_text.clear();
            state.search_min_size_text.clear();
            state.search_max_size_text.clear();
            state.search_results = None;
            state.search_last_query = None;
            state.search_has_run = false;
            state.search_display_limit = SEARCH_UI_PAGE;
            state.search_selected = None;
            state.search_last_click = None;
            state.search_error = None;
            state.search_form_error = None;
            state.search_result = None;
        }
        app.set_search_query_text(SharedString::default());
        app.set_search_extensions_text(SharedString::default());
        app.set_search_date_from_text(SharedString::default());
        app.set_search_date_to_text(SharedString::default());
        app.set_search_min_size_text(SharedString::default());
        app.set_search_max_size_text(SharedString::default());
        app.set_search_type_open(false);
        app.set_folders_open(false);
        self.refresh(app);
    }

    fn search_query_changed(&self, app: &AppWindow, text: &str) {
        {
            let mut state = self.state.borrow_mut();
            if state.search_indexing || state.search_running {
                return;
            }
            if state.search_query == text {
                return;
            }
            state.search_query = text.to_owned();
            state.search_form_error = None;
            state.search_error = None;
            state.search_results = None;
            state.search_last_query = None;
            state.search_has_run = false;
            state.search_display_limit = SEARCH_UI_PAGE;
            state.search_selected = None;
            state.search_last_click = None;
            state.search_result = None;
        }
        self.refresh(app);
    }

    fn search_filter_text_changed(&self, app: &AppWindow, field: SearchFilterField, text: &str) {
        {
            let mut state = self.state.borrow_mut();
            if state.search_indexing || state.search_running {
                return;
            }
            let target = match field {
                SearchFilterField::Extensions => &mut state.search_extensions_text,
                SearchFilterField::DateFrom => &mut state.search_date_from_text,
                SearchFilterField::DateTo => &mut state.search_date_to_text,
                SearchFilterField::MinSize => &mut state.search_min_size_text,
                SearchFilterField::MaxSize => &mut state.search_max_size_text,
            };
            if target == text {
                return;
            }
            *target = text.to_owned();
            state.search_form_error = None;
            state.search_error = None;
        }
        self.refresh(app);
    }

    fn search_mode_selected(&self, app: &AppWindow, index: i32) {
        let spawned = {
            let mut state = self.state.borrow_mut();
            if state.search_indexing || state.search_running {
                return;
            }
            let mode = match index {
                0 => SearchMode::Name,
                1 => SearchMode::Content,
                _ => SearchMode::Both,
            };
            if state.search_mode == mode {
                return;
            }
            state.search_mode = mode;
            state.search_form_error = None;
            rerun_search_if_active(&mut state)
        };
        if spawned {
            self.start_timer(app);
        }
        self.refresh(app);
    }

    fn search_match_selected(&self, app: &AppWindow, index: i32) {
        let spawned = {
            let mut state = self.state.borrow_mut();
            if state.search_indexing || state.search_running {
                return;
            }
            let mode = if index == 1 {
                MatchMode::Any
            } else {
                MatchMode::All
            };
            if state.search_match_mode == mode {
                return;
            }
            state.search_match_mode = mode;
            state.search_form_error = None;
            rerun_search_if_active(&mut state)
        };
        if spawned {
            self.start_timer(app);
        }
        self.refresh(app);
    }

    fn search_regex_toggled(&self, app: &AppWindow) {
        let spawned = {
            let mut state = self.state.borrow_mut();
            if state.search_indexing || state.search_running {
                return;
            }
            state.search_regex = !state.search_regex;
            state.search_form_error = None;
            rerun_search_if_active(&mut state)
        };
        if spawned {
            self.start_timer(app);
        }
        self.refresh(app);
    }

    fn search_case_toggled(&self, app: &AppWindow) {
        let spawned = {
            let mut state = self.state.borrow_mut();
            if state.search_indexing || state.search_running {
                return;
            }
            state.search_case_sensitive = !state.search_case_sensitive;
            state.search_form_error = None;
            rerun_search_if_active(&mut state)
        };
        if spawned {
            self.start_timer(app);
        }
        self.refresh(app);
    }

    fn search_ocr_toggled(&self, app: &AppWindow) {
        let spawned = {
            let mut state = self.state.borrow_mut();
            if state.search_indexing || state.search_running {
                return;
            }
            if !selected_folder_ocr_search_ready(&state) {
                return;
            }
            state.search_include_ocr = !state.search_include_ocr;
            state.search_form_error = None;
            state.search_error = None;
            rerun_search_if_active(&mut state)
        };
        if spawned {
            self.start_timer(app);
        }
        self.refresh(app);
    }

    fn search_type_selected(&self, app: &AppWindow, index: i32) {
        let spawned = {
            let mut state = self.state.borrow_mut();
            if state.search_indexing || state.search_running {
                return;
            }
            let next = index.max(0) as usize;
            if state.search_type_index == next {
                return;
            }
            state.search_type_index = next;
            state.search_form_error = None;
            rerun_search_if_active(&mut state)
        };
        if spawned {
            self.start_timer(app);
        }
        self.refresh(app);
    }

    fn search_load_more(&self, app: &AppWindow) {
        let spawned = {
            let mut state = self.state.borrow_mut();
            if state.search_indexing || state.search_running || state.search_stats_loading {
                return;
            }
            let Some(results) = state.search_results.as_ref() else {
                return;
            };
            let hits_len = results.hits.len();
            let total = results.total_matches;
            let displayed = hits_len.min(state.search_display_limit);
            if displayed < hits_len {
                state.search_display_limit = (displayed + SEARCH_UI_PAGE).min(hits_len);
                state.search_last_click = None;
                false
            } else if hits_len < total {
                let Some(mut query) = state.search_last_query.clone() else {
                    return;
                };
                let Some(path) = state.selected.clone() else {
                    return;
                };
                query.limit = query
                    .limit
                    .max(SEARCH_FETCH_STEP)
                    .saturating_add(SEARCH_FETCH_STEP);
                state.search_display_limit = displayed.saturating_add(SEARCH_UI_PAGE);
                state.search_last_click = None;
                begin_search(&mut state, path, query, true)
            } else {
                false
            }
        };
        if spawned {
            self.start_timer(app);
        }
        self.refresh(app);
    }

    fn search_row_clicked(&self, app: &AppWindow, index: i32) {
        let open_entry = {
            let mut state = self.state.borrow_mut();
            let Some(hit) = search_hit_at(&state, index) else {
                return;
            };
            let now = Instant::now();
            let is_double = is_double_click(
                state.search_last_click.as_ref(),
                &hit.path,
                now,
                OVERVIEW_DOUBLE_CLICK,
            );
            state.search_selected = Some(hit.path.clone());
            state.search_result = None;
            if is_double {
                state.search_last_click = None;
                Some(hit)
            } else {
                state.search_last_click = Some((hit.path.clone(), now));
                None
            }
        };
        if let Some(hit) = open_entry {
            let outcome = open_path(&hit.path);
            self.set_search_outcome(app, outcome, "search_open_failed");
        } else {
            self.refresh(app);
        }
    }

    fn search_open_selected(&self, app: &AppWindow) {
        let hit = {
            let state = self.state.borrow();
            selected_search_hit(&state)
        };
        let Some(hit) = hit else {
            return;
        };
        let outcome = open_path(&hit.path);
        self.set_search_outcome(app, outcome, "search_open_failed");
    }

    fn search_reveal_selected(&self, app: &AppWindow) {
        let hit = {
            let state = self.state.borrow();
            selected_search_hit(&state)
        };
        let Some(hit) = hit else {
            return;
        };
        let outcome = reveal_in_folder(&hit.path);
        self.set_search_outcome(app, outcome, "search_reveal_failed");
    }

    fn search_copy_selected(&self, app: &AppWindow) {
        let path = {
            let state = self.state.borrow();
            selected_search_hit(&state).map(|hit| hit.path.to_string_lossy().into_owned())
        };
        let Some(path) = path else {
            return;
        };
        let outcome = {
            let mut state = self.state.borrow_mut();
            copy_to_clipboard(&mut state.search_clipboard, &path)
        };
        {
            let mut state = self.state.borrow_mut();
            let s = Strings::load(state.language);
            state.search_result = Some(match outcome {
                Ok(()) => (s.text("search_copied"), 1),
                Err(message) => (s.format("search_copy_failed", &[("msg", &message)]), 3),
            });
        }
        self.refresh(app);
    }

    fn set_search_outcome(&self, app: &AppWindow, outcome: Result<(), String>, error_key: &str) {
        {
            let mut state = self.state.borrow_mut();
            let s = Strings::load(state.language);
            state.search_result = match outcome {
                Ok(()) => None,
                Err(message) => Some((s.format(error_key, &[("msg", &message)]), 3)),
            };
        }
        self.refresh(app);
    }

    // ----- Settings tab -------------------------------------------------

    fn settings_date_selected(&self, app: &AppWindow, index: i32) {
        {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
            let Some(path) = state.selected.clone() else {
                return;
            };
            let date_source = match index {
                1 => DateSource::Created,
                2 => DateSource::Accessed,
                3 => DateSource::Exif,
                _ => DateSource::Modified,
            };
            let changed = {
                let settings = state.config.ensure_folder(&path);
                if settings.date_source != date_source {
                    settings.date_source = date_source;
                    true
                } else {
                    false
                }
            };
            if changed {
                invalidate_plan(&mut state, "sort_settings_changed");
                if persist(&mut state) {
                    state.settings_saved_note = true;
                }
            }
        }
        self.refresh(app);
    }

    fn settings_move_subfolders_toggled(&self, app: &AppWindow) {
        {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
            let Some(path) = state.selected.clone() else {
                return;
            };
            {
                let settings = state.config.ensure_folder(&path);
                settings.move_subfolders = !settings.move_subfolders;
            }
            invalidate_plan(&mut state, "sort_settings_changed");
            if persist(&mut state) {
                state.settings_saved_note = true;
            }
        }
        self.refresh(app);
    }

    fn settings_glob_changed(&self, app: &AppWindow, include: bool, text: &str) {
        let needs_timer = {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
            apply_glob_edit(&mut state, include, text);
            state.settings_dirty
        };
        if needs_timer && !self.timer.running() {
            self.start_timer(app);
        }
        self.refresh(app);
    }

    fn settings_group_toggled(&self, app: &AppWindow, include: bool, id: &str) {
        {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
            let Some(path) = state.selected.clone() else {
                return;
            };
            let Some(group_id) = FileType::FILTER_GROUPS
                .iter()
                .find(|ty| ty.id() == id)
                .map(|ty| ty.id().to_owned())
            else {
                return;
            };
            let changed = {
                let settings = state.config.ensure_folder(&path);
                let groups = if include {
                    &mut settings.include_groups
                } else {
                    &mut settings.exclude_groups
                };
                let mut updated = groups.clone();
                if let Some(pos) = updated.iter().position(|existing| existing == &group_id) {
                    updated.remove(pos);
                } else {
                    updated.push(group_id);
                }
                let updated = normalize_group_list(&updated);
                if *groups != updated {
                    *groups = updated;
                    true
                } else {
                    false
                }
            };
            if changed {
                invalidate_plan(&mut state, "sort_settings_changed");
                if persist(&mut state) {
                    state.settings_saved_note = true;
                }
            }
        }
        self.refresh(app);
    }

    fn settings_groups_set(&self, app: &AppWindow, include: bool, all: bool) {
        {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
            let Some(path) = state.selected.clone() else {
                return;
            };
            let target = if all {
                all_filter_group_ids()
            } else {
                Vec::new()
            };
            let changed = {
                let settings = state.config.ensure_folder(&path);
                let groups = if include {
                    &mut settings.include_groups
                } else {
                    &mut settings.exclude_groups
                };
                if *groups != target {
                    *groups = target;
                    true
                } else {
                    false
                }
            };
            if changed {
                invalidate_plan(&mut state, "sort_settings_changed");
                if persist(&mut state) {
                    state.settings_saved_note = true;
                }
            }
        }
        self.refresh(app);
    }

    fn settings_index_content_toggled(&self, app: &AppWindow) {
        {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
            let Some(path) = state.selected.clone() else {
                return;
            };
            {
                let settings = state.config.ensure_folder(&path);
                settings.search.index_content = !settings.search.index_content;
            }
            if persist(&mut state) {
                state.settings_saved_note = true;
            }
        }
        self.refresh(app);
    }

    fn settings_ocr_toggled(&self, app: &AppWindow) {
        {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
            let Some(path) = state.selected.clone() else {
                return;
            };
            let settings = state
                .config
                .folder(&path)
                .cloned()
                .unwrap_or_else(|| FolderSettings::new(&path));
            if !settings.search.index_content
                || !ocr_tool_ready(&state.ocr_availability, &settings.search.ocr_languages)
            {
                return;
            }
            let settings = state.config.ensure_folder(&path);
            settings.search.ocr_enabled = !settings.search.ocr_enabled;
            if persist(&mut state) {
                state.settings_saved_note = true;
            }
            // OCR changes invalidate existing search results: clear them so
            // stale OCR hits are not shown with the new settings.
            reset_search_state(&mut state);
        }
        self.refresh(app);
    }

    fn settings_include_ocr_toggled(&self, app: &AppWindow) {
        {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
            let Some(path) = state.selected.clone() else {
                return;
            };
            let settings = state
                .config
                .folder(&path)
                .cloned()
                .unwrap_or_else(|| FolderSettings::new(&path));
            if !settings.search.index_content
                || !settings.search.ocr_enabled
                || !ocr_tool_ready(&state.ocr_availability, &settings.search.ocr_languages)
            {
                return;
            }
            let settings = state.config.ensure_folder(&path);
            settings.search.include_ocr_in_content = !settings.search.include_ocr_in_content;
            if persist(&mut state) {
                state.settings_saved_note = true;
            }
            reset_search_state(&mut state);
        }
        self.refresh(app);
    }

    fn settings_autosort_toggled(&self, app: &AppWindow) {
        let should_sync = {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
            let Some(path) = state.selected.clone() else {
                return;
            };
            {
                let settings = state.config.ensure_folder(&path);
                settings.autosort.enabled = !settings.autosort.enabled;
            }
            let ok = persist(&mut state);
            state.settings_saved_note = ok;
            ok
        };
        if should_sync {
            self.sync_autostart_now(app);
        } else {
            self.refresh(app);
        }
    }

    fn settings_autosort_trigger_selected(&self, app: &AppWindow, index: i32) {
        let should_sync = {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
            let Some(path) = state.selected.clone() else {
                return;
            };
            let trigger = if index == 1 {
                AutosortTrigger::Schedule
            } else {
                AutosortTrigger::Logon
            };
            let changed = {
                let settings = state.config.ensure_folder(&path);
                if settings.autosort.trigger != trigger {
                    settings.autosort.trigger = trigger;
                    true
                } else {
                    false
                }
            };
            if !changed {
                false
            } else {
                let ok = persist(&mut state);
                if ok {
                    state.settings_saved_note = true;
                    state
                        .config
                        .folder(&path)
                        .map(|settings| settings.autosort.enabled)
                        .unwrap_or(false)
                } else {
                    false
                }
            }
        };
        if should_sync {
            self.sync_autostart_now(app);
        } else {
            self.refresh(app);
        }
    }

    fn settings_autosort_schedule_changed(&self, app: &AppWindow, text: &str) {
        let should_sync = {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
            let Some(path) = state.selected.clone() else {
                return;
            };
            if parse_daily_schedule(text).is_none() {
                let s = Strings::load(state.language);
                state.settings_errors.autosort_schedule = Some(s.text("settings_schedule_error"));
                false
            } else {
                state.settings_errors.autosort_schedule = None;
                let trimmed = text.trim().to_owned();
                let changed = {
                    let settings = state.config.ensure_folder(&path);
                    if settings.autosort.schedule != trimmed {
                        settings.autosort.schedule = trimmed;
                        true
                    } else {
                        false
                    }
                };
                if !changed {
                    false
                } else {
                    let ok = persist(&mut state);
                    if ok {
                        state.settings_saved_note = true;
                        state
                            .config
                            .folder(&path)
                            .map(|settings| settings.autosort.enabled)
                            .unwrap_or(false)
                    } else {
                        false
                    }
                }
            }
        };
        if should_sync {
            self.sync_autostart_now(app);
        } else {
            self.refresh(app);
        }
    }

    fn sync_autostart_now(&self, app: &AppWindow) {
        {
            let mut state = self.state.borrow_mut();
            sync_autostart_state(&mut state);
        }
        self.refresh(app);
    }

    fn settings_number_changed(&self, app: &AppWindow, size: bool, text: &str) {
        let needs_timer = {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
            apply_number_edit(&mut state, size, text);
            state.settings_dirty
        };
        if needs_timer && !self.timer.running() {
            self.start_timer(app);
        }
        self.refresh(app);
    }

    fn settings_folder_lang_selected(&self, app: &AppWindow, index: i32) {
        {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
            let Some(path) = state.selected.clone() else {
                return;
            };
            let language = folder_language_from_index(index);
            let changed = {
                let settings = state.config.ensure_folder(&path);
                if settings.folder_language != language {
                    settings.folder_language = language;
                    true
                } else {
                    false
                }
            };
            if changed {
                invalidate_plan(&mut state, "sort_settings_changed");
                if persist(&mut state) {
                    state.settings_saved_note = true;
                }
            }
            update_lang_mismatch(&mut state);
        }
        self.refresh(app);
    }

    fn settings_reset(&self, app: &AppWindow) {
        {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
            let Some(path) = state.selected.clone() else {
                return;
            };
            state.settings_dirty = false;
            state.settings_dirty_since = None;
            state
                .config
                .folders
                .insert(path_key(&path), FolderSettings::new(&path));
            state.settings_errors = SettingsErrors::default();
            state.settings_save_error = None;
            invalidate_plan(&mut state, "sort_settings_changed");
            let ok = persist(&mut state);
            state.settings_saved_note = ok;
            if ok {
                sync_autostart_state(&mut state);
            }
            update_lang_mismatch(&mut state);
        }
        sync_settings_text(app, &self.state.borrow());
        self.refresh(app);
    }

    fn settings_remove_requested(&self, app: &AppWindow) {
        {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
            let Some(path) = state.selected.clone() else {
                return;
            };
            let s = Strings::load(state.language);
            let message = s.format(
                "confirm_remove_folder_message",
                &[("path", &path.to_string_lossy())],
            );
            show_confirm(
                app,
                &s.text("confirm_remove_folder_title"),
                &message,
                &s.text("confirm_remove_folder_ok"),
                &s.text("confirm_cancel"),
            );
            state.confirm = Some(ConfirmAction::RemoveFolder { path });
        }
        self.refresh(app);
    }

    // ----- Journal tab --------------------------------------------------

    fn journal_filter_selected(&self, app: &AppWindow, index: i32) {
        {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
            let paths = journal_filter_paths(&state.operations);
            state.journal_filter_key = paths
                .get(index.max(0) as usize)
                .and_then(|path| path.as_ref().map(|path| simple_key(path)));
            state.journal_result = None;
            normalize_journal_selection(&mut state);
        }
        self.refresh(app);
    }

    fn journal_refresh(&self, app: &AppWindow) {
        {
            let mut state = self.state.borrow_mut();
            reload_journal(&mut state);
            state.journal_result = None;
        }
        self.refresh(app);
    }

    fn journal_selected(&self, app: &AppWindow, index: i32) {
        {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
            let ids: Vec<String> = filtered_journal_ops(&state)
                .iter()
                .map(|op| op.id.clone())
                .collect();
            if let Some(id) = ids.get(index.max(0) as usize) {
                state.journal_selected_id = Some(id.clone());
                state.journal_result = None;
            }
        }
        self.refresh(app);
    }

    fn journal_undo_requested(&self, app: &AppWindow) {
        {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
            let Some(id) = state.journal_selected_id.clone() else {
                return;
            };
            let Some(op) = state.operations.iter().find(|op| op.id == id).cloned() else {
                return;
            };
            let s = Strings::load(state.language);
            if let Some(reason) = undo_block_reason(&op) {
                state.journal_result = Some((undo_block_label(&s, reason), 3));
            } else {
                let eligible = op
                    .items
                    .iter()
                    .filter(|item| {
                        item.state == ItemState::Moved
                            || (item.state == ItemState::Undone
                                && item
                                    .attachments
                                    .iter()
                                    .any(|attachment| attachment.state == ItemState::Moved))
                    })
                    .count();
                let message = s.format(
                    "confirm_undo_message",
                    &[
                        ("n", &eligible.to_string()),
                        ("folder", &op.parent.to_string_lossy()),
                    ],
                );
                show_confirm(
                    app,
                    &s.text("confirm_undo_title"),
                    &message,
                    &s.text("confirm_undo_ok"),
                    &s.text("confirm_undo_cancel"),
                );
                state.confirm = Some(ConfirmAction::Undo { op_id: id });
            }
        }
        self.refresh(app);
    }

    // ----- Confirmation overlay ----------------------------------------

    fn confirm_accept(&self, app: &AppWindow) {
        app.set_confirm_visible(false);
        let mut stats_spawned = false;
        let mut run_execute: Option<bool> = None;
        let spawned = {
            let mut state = self.state.borrow_mut();
            let Some(action) = state.confirm.take() else {
                return;
            };
            match action {
                ConfirmAction::RemoveFolder { path } => {
                    state.settings_dirty = false;
                    state.settings_dirty_since = None;
                    state.config.remove_folder(&path);
                    let folders = saved_folders(&state.config);
                    let next = folders.first().cloned();
                    state.selected = next.clone();
                    state.config.ui.last_folder = next;
                    state.plan = None;
                    state.batch_plan = None;
                    state.batch_selected.remove(&path_key(&path));
                    state.result = None;
                    state.progress_done = 0;
                    state.progress_total = 0;
                    state.progress_current = None;
                    state.settings_general = false;
                    state.settings_errors = SettingsErrors::default();
                    state.settings_saved_note = false;
                    state.settings_save_error = None;
                    state.journal_result = None;
                    update_lang_mismatch(&mut state);
                    let saved = persist(&mut state);
                    if saved {
                        // Removing the last autosort-enabled folder must also
                        // remove its OS logon/timer/task entries.
                        sync_autostart_state(&mut state);
                    }
                    reset_overview_state(&mut state);
                    reset_search_state(&mut state);
                    // The index contains extracted text: do not keep it after
                    // the folder is removed from the saved list.
                    if let Err(err) = delete_index(&state.paths, &path) {
                        if state.settings_save_error.is_none() {
                            let s = Strings::load(state.language);
                            state.settings_save_error = Some(
                                s.format("search_index_delete_error", &[("msg", &err.to_string())]),
                            );
                        }
                    }
                    if app.get_active_tab() == 2 {
                        stats_spawned = spawn_search_stats(&mut state, false);
                    }
                    false
                }
                ConfirmAction::Undo { op_id } => {
                    if state.job.is_some() {
                        false
                    } else {
                        log_event(&state, LogLevel::Info, &format!("undo started: op={op_id}"));
                        let cancel = Arc::new(AtomicBool::new(false));
                        let tx = state.tx.clone();
                        let paths = state.paths.clone();
                        state.job = Some(JobKind::Undo);
                        state.cancel = Some(Arc::clone(&cancel));
                        state.journal_result = None;
                        state.progress_done = 0;
                        state.progress_total = 0;
                        state.progress_current = None;
                        std::thread::spawn(move || {
                            let mut progress = |event: ExecProgress| {
                                let _ = tx.send(WorkerEvent::Progress(event));
                            };
                            let result = undo_operation(&op_id, &paths, &cancel, &mut progress);
                            let _ = tx.send(WorkerEvent::UndoDone(result));
                        });
                        true
                    }
                }
                ConfirmAction::SelectPolicy { path, policy } => {
                    apply_policy_choice(&mut state, &path, policy);
                    false
                }
                ConfirmAction::ResolveOverwrite { apply_all, batch } => {
                    if batch {
                        apply_batch_conflict_choice(
                            &mut state,
                            ConflictChoice::Overwrite,
                            apply_all,
                        );
                    } else {
                        apply_conflict_choice(&mut state, ConflictChoice::Overwrite, apply_all);
                    }
                    false
                }
                ConfirmAction::ExecuteOverwrite { batch } => {
                    state.overwrite_confirmed = true;
                    run_execute = Some(batch);
                    false
                }
            }
        };
        sync_settings_text(app, &self.state.borrow());
        if let Some(batch) = run_execute {
            if batch {
                self.execute_batch(app);
            } else {
                self.execute_single(app);
            }
            return;
        }
        self.refresh(app);
        if spawned || stats_spawned {
            self.start_timer(app);
        }
    }

    fn confirm_dismiss(&self, app: &AppWindow) {
        {
            let mut state = self.state.borrow_mut();
            state.confirm = None;
        }
        app.set_confirm_visible(false);
        self.refresh(app);
    }

    fn start_timer(&self, app: &AppWindow) {
        let state = Rc::clone(&self.state);
        let weak: Weak<AppWindow> = app.as_weak();
        let cb_timer = Rc::clone(&self.timer);
        self.timer
            .start(TimerMode::Repeated, Duration::from_millis(50), move || {
                let idle = {
                    let mut st = state.borrow_mut();
                    let mut events = Vec::new();
                    while let Ok(event) = st.rx.try_recv() {
                        events.push(event);
                    }
                    if !events.is_empty() {
                        apply_events(&mut st, events);
                    }
                    if let Some(since) = st.settings_dirty_since {
                        if st.job.is_none() && since.elapsed() >= SETTINGS_SAVE_DELAY {
                            flush_settings_save(&mut st);
                        }
                    }
                    st.job.is_none()
                        && st.settings_dirty_since.is_none()
                        && !st.overview_loading
                        && !st.search_stats_loading
                        && !st.search_indexing
                        && !st.search_running
                        && !st.dup_running
                };
                if let Some(app) = weak.upgrade() {
                    refresh_all(&app, &state.borrow());
                }
                if idle {
                    cb_timer.stop();
                }
            });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OverviewNodeRef {
    Year(u32),
    Month(u32, u32),
    Day(u32, u32, u32),
}

fn flatten_overview(
    tree: &OverviewTree,
    expanded_years: &BTreeSet<u32>,
    expanded_months: &BTreeSet<(u32, u32)>,
) -> Vec<OverviewNodeRef> {
    let mut nodes = Vec::new();
    for year in &tree.years {
        nodes.push(OverviewNodeRef::Year(year.year));
        if !expanded_years.contains(&year.year) {
            continue;
        }
        for month in &year.months {
            nodes.push(OverviewNodeRef::Month(year.year, month.month));
            if !expanded_months.contains(&(year.year, month.month)) {
                continue;
            }
            for day in &month.days {
                nodes.push(OverviewNodeRef::Day(year.year, month.month, day.day));
            }
        }
    }
    nodes
}

fn build_overview_tree_rows(
    tree: &OverviewTree,
    expanded_years: &BTreeSet<u32>,
    expanded_months: &BTreeSet<(u32, u32)>,
    selected_day: Option<DayKey>,
) -> Vec<OverviewTreeRow> {
    let mut rows = Vec::new();
    for year in &tree.years {
        rows.push(OverviewTreeRow {
            label: SharedString::from(tree_label(0, year.year)),
            count: SharedString::from(format!("({})", year.item_count)),
            size: SharedString::from(format_size(year.total_size)),
            depth: 0,
            expanded: expanded_years.contains(&year.year),
            selected: false,
            kind: 0,
        });
        if !expanded_years.contains(&year.year) {
            continue;
        }
        for month in &year.months {
            rows.push(OverviewTreeRow {
                label: SharedString::from(tree_label(1, month.month)),
                count: SharedString::from(format!("({})", month.item_count)),
                size: SharedString::from(format_size(month.total_size)),
                depth: 1,
                expanded: expanded_months.contains(&(year.year, month.month)),
                selected: false,
                kind: 1,
            });
            if !expanded_months.contains(&(year.year, month.month)) {
                continue;
            }
            for day in &month.days {
                rows.push(OverviewTreeRow {
                    label: SharedString::from(tree_label(2, day.day)),
                    count: SharedString::from(format!("({})", day.item_count)),
                    size: SharedString::from(format_size(day.total_size)),
                    depth: 2,
                    expanded: false,
                    selected: selected_day == Some((year.year, month.month, day.day)),
                    kind: 2,
                });
            }
        }
    }
    rows
}

fn build_overview_chips(
    day: &DayContents,
    s: &Strings,
    folder_language: FolderLanguage,
    selected: Option<FileType>,
) -> (Vec<OverviewChip>, i32, f32) {
    let mut options: Vec<(Option<FileType>, usize)> = vec![(None, day.entries.len())];
    options.extend(
        day.type_counts()
            .into_iter()
            .map(|(ty, count)| (Some(ty), count)),
    );
    let mut chips = Vec::with_capacity(options.len());
    let mut total_width = 4.0f32;
    let mut selected_index = 0i32;
    for (index, (filter, count)) in options.iter().enumerate() {
        let label = chip_label(s, folder_language, *filter, *count);
        let width = chip_width(&label);
        total_width += width as f32 + if index > 0 { 6.0 } else { 0.0 };
        if *filter == selected {
            selected_index = index as i32;
        }
        chips.push(OverviewChip {
            label: SharedString::from(label),
            width,
        });
    }
    (chips, selected_index, total_width)
}

fn reset_overview_state(state: &mut AppState) {
    state.overview = None;
    state.overview_loaded_key = None;
    state.overview_loading = false;
    state.overview_request_key = None;
    state.overview_error = None;
    state.overview_expanded_years.clear();
    state.overview_expanded_months.clear();
    state.overview_selected_day = None;
    state.overview_day = None;
    state.overview_type_filter = None;
    state.overview_day_limit = OVERVIEW_PAGE;
    state.overview_selected_entry = None;
    state.overview_last_click = None;
    state.overview_result = None;
}

/// Starts a background overview scan for the selected folder.
///
/// With `force = false` nothing happens when the folder is already being
/// scanned or its tree is already loaded. Returns `true` when a worker thread
/// was spawned (the caller must start the polling timer).
fn spawn_overview_refresh(state: &mut AppState, force: bool) -> bool {
    let Some(path) = state.selected.clone() else {
        return false;
    };
    let key = path_key(&path);
    if state.overview_loading && state.overview_request_key.as_deref() == Some(key.as_str()) {
        return false;
    }
    if !force
        && state.overview.is_some()
        && state.overview_loaded_key.as_deref() == Some(key.as_str())
    {
        return false;
    }
    if !path.is_dir() {
        state.overview = None;
        state.overview_loaded_key = None;
        state.overview_loading = false;
        state.overview_request_key = None;
        state.overview_selected_day = None;
        state.overview_day = None;
        state.overview_selected_entry = None;
        let s = Strings::load(state.language);
        state.overview_error = Some(s.text("overview_error_missing"));
        return false;
    }
    let tx = state.tx.clone();
    state.overview_loading = true;
    state.overview_request_key = Some(key.clone());
    state.overview_error = None;
    state.overview_result = None;
    state.overview_last_click = None;
    state.overview_day_limit = OVERVIEW_PAGE;
    std::thread::spawn(move || {
        let result = scan_overview(&path);
        let _ = tx.send(WorkerEvent::OverviewDone {
            folder_key: key,
            result,
        });
    });
    true
}

fn apply_overview_tree(state: &mut AppState, tree: OverviewTree) {
    let previous = state
        .overview_selected_day
        .filter(|key| tree.find_day(*key).is_some());
    let selection = previous.or_else(|| tree.newest_day());
    state.overview = Some(tree);
    state.overview_selected_day = selection;
    state.overview_day = None;
    state.overview_selected_entry = None;
    state.overview_day_limit = OVERVIEW_PAGE;
    if let Some(key) = selection {
        state.overview_expanded_years.insert(key.0);
        state.overview_expanded_months.insert((key.0, key.1));
        if previous.is_none() {
            state.overview_type_filter = None;
        }
        reload_overview_day(state);
    } else {
        state.overview_type_filter = None;
    }
}

fn reload_overview_day(state: &mut AppState) {
    state.overview_day = None;
    state.overview_last_click = None;
    let Some(key) = state.overview_selected_day else {
        return;
    };
    let Some(path) = state
        .overview
        .as_ref()
        .and_then(|tree| tree.find_day(key))
        .map(|day| day.path.clone())
    else {
        return;
    };
    match load_day(&path) {
        Ok(contents) => {
            if let Some(filter) = state.overview_type_filter {
                if !contents.has_type(filter) {
                    state.overview_type_filter = None;
                }
            }
            if let Some(selected) = &state.overview_selected_entry {
                if !contents.entries.iter().any(|entry| &entry.path == selected) {
                    state.overview_selected_entry = None;
                }
            }
            state.overview_day = Some(contents);
        }
        Err(err) => {
            let s = Strings::load(state.language);
            state.overview_day = None;
            state.overview_result = Some((format_overview_error(&s, &err), 3));
        }
    }
}

fn select_overview_day(state: &mut AppState, key: DayKey) -> bool {
    let exists = state
        .overview
        .as_ref()
        .is_some_and(|tree| tree.find_day(key).is_some());
    if !exists {
        return false;
    }
    state.overview_selected_day = Some(key);
    state.overview_expanded_years.insert(key.0);
    state.overview_expanded_months.insert((key.0, key.1));
    state.overview_type_filter = None;
    state.overview_selected_entry = None;
    state.overview_day_limit = OVERVIEW_PAGE;
    state.overview_result = None;
    reload_overview_day(state);
    true
}

fn overview_entry_at(state: &AppState, index: i32) -> Option<DayEntry> {
    if index < 0 {
        return None;
    }
    let day = state.overview_day.as_ref()?;
    let filter = state.overview_type_filter;
    day.entries
        .iter()
        .filter(|entry| match filter {
            Some(ty) => entry.file_type == ty,
            None => true,
        })
        .take(state.overview_day_limit)
        .nth(index as usize)
        .cloned()
}

fn selected_overview_entry(state: &AppState) -> Option<DayEntry> {
    let path = state.overview_selected_entry.as_ref()?;
    let day = state.overview_day.as_ref()?;
    day.entries
        .iter()
        .find(|entry| &entry.path == path)
        .cloned()
}

fn reset_search_state(state: &mut AppState) {
    if let Some(flag) = &state.search_index_cancel {
        flag.store(true, Ordering::Relaxed);
    }
    if let Some(flag) = &state.search_cancel {
        flag.store(true, Ordering::Relaxed);
    }
    if let Some(flag) = &state.dup_cancel {
        flag.store(true, Ordering::Relaxed);
    }
    state.search_stats = None;
    state.search_stats_key = None;
    state.search_stats_loading = false;
    state.search_stats_request_key = None;
    state.search_indexing = false;
    state.search_index_key = None;
    state.search_index_cancel = None;
    state.search_index_progress = None;
    state.search_running = false;
    state.search_request_id = state.search_request_id.wrapping_add(1);
    state.search_request_key = None;
    state.search_cancel = None;
    state.search_progress = None;
    state.search_results = None;
    state.search_last_query = None;
    state.search_has_run = false;
    state.search_display_limit = SEARCH_UI_PAGE;
    state.search_selected = None;
    state.search_last_click = None;
    state.search_error = None;
    state.search_form_error = None;
    state.search_result = None;
    state.dup_running = false;
    state.dup_request_id = state.dup_request_id.wrapping_add(1);
    state.dup_request_key = None;
    state.dup_cancel = None;
    state.dup_progress = None;
    state.dup_report = None;
    state.dup_has_run = false;
    state.dup_display_limit = SEARCH_UI_PAGE;
    state.dup_selected = None;
    state.dup_last_click = None;
    state.dup_error = None;
    state.dup_result = None;
}

fn selected_duplicate_path(state: &AppState) -> Option<PathBuf> {
    let selected = state.dup_selected.as_ref()?;
    let report = state.dup_report.as_ref()?;
    if report
        .groups
        .iter()
        .any(|group| group.files.iter().any(|path| path == selected))
    {
        Some(selected.clone())
    } else {
        None
    }
}

fn folder_ocr_search_ready(state: &AppState, settings: &FolderSettings) -> bool {
    settings.search.index_content
        && settings.search.ocr_enabled
        && settings.search.include_ocr_in_content
        && ocr_tool_ready(&state.ocr_availability, &settings.search.ocr_languages)
}

fn selected_folder_ocr_search_ready(state: &AppState) -> bool {
    let Some(path) = state.selected.as_ref() else {
        return false;
    };
    let defaults = FolderSettings::new(path.as_path());
    let settings = state.config.folder(path).unwrap_or(&defaults);
    folder_ocr_search_ready(state, settings)
}

fn build_search_query(state: &AppState, limit: usize) -> Result<SearchQuery, String> {
    let s = Strings::load(state.language);
    let date_from =
        parse_date(&state.search_date_from_text).map_err(|_| s.text("search_invalid_date"))?;
    let date_to =
        parse_date(&state.search_date_to_text).map_err(|_| s.text("search_invalid_date"))?;
    if let (Some(from), Some(to)) = (date_from, date_to) {
        if from > to {
            return Err(s.text("search_invalid_range"));
        }
    }
    let min_size =
        parse_size_kb(&state.search_min_size_text).map_err(|_| s.text("search_invalid_size"))?;
    let max_size =
        parse_size_kb(&state.search_max_size_text).map_err(|_| s.text("search_invalid_size"))?;
    if let (Some(min), Some(max)) = (min_size, max_size) {
        if min > max {
            return Err(s.text("search_invalid_size_range"));
        }
    }
    Ok(SearchQuery {
        text: state.search_query.trim().to_owned(),
        mode: state.search_mode,
        match_mode: state.search_match_mode,
        regex: state.search_regex,
        case_sensitive: state.search_case_sensitive,
        include_ocr: state.search_include_ocr && selected_folder_ocr_search_ready(state),
        kinds: type_filter_at(state.search_type_index)
            .into_iter()
            .collect(),
        extensions: parse_extensions(&state.search_extensions_text),
        date_from,
        date_to,
        min_size,
        max_size,
        limit,
    })
}

/// Loads index statistics for the selected folder in a background thread.
fn spawn_search_stats(state: &mut AppState, force: bool) -> bool {
    let Some(path) = state.selected.clone() else {
        state.search_stats = None;
        state.search_stats_key = None;
        state.search_stats_loading = false;
        state.search_stats_request_key = None;
        return false;
    };
    if state.search_indexing || state.search_running {
        return false;
    }
    let key = path_key(&path);
    if state.search_stats_loading && state.search_stats_request_key.as_deref() == Some(key.as_str())
    {
        return false;
    }
    if !force
        && state.search_stats.is_some()
        && state.search_stats_key.as_deref() == Some(key.as_str())
    {
        return false;
    }
    if !path.is_dir() || state.guard.check(&path).is_err() {
        state.search_stats = None;
        state.search_stats_key = None;
        state.search_stats_loading = false;
        state.search_stats_request_key = None;
        return false;
    }
    let tx = state.tx.clone();
    let paths = state.paths.clone();
    state.search_stats_loading = true;
    state.search_stats_request_key = Some(key.clone());
    state.search_error = None;
    std::thread::spawn(move || {
        let result = SearchIndex::open(&paths, &path).and_then(|index| index.stats());
        let _ = tx.send(WorkerEvent::SearchStatsDone {
            folder_key: key,
            result,
        });
    });
    true
}

/// Starts a background incremental indexing run for the selected folder.
fn spawn_search_index(state: &mut AppState) -> bool {
    if state.search_indexing || state.search_running || state.search_stats_loading {
        return false;
    }
    let Some(path) = state.selected.clone() else {
        return false;
    };
    if !path.is_dir() || state.guard.check(&path).is_err() {
        return false;
    }
    let settings = state
        .config
        .folder(&path)
        .cloned()
        .unwrap_or_else(|| FolderSettings::new(&path));
    let ocr_enabled = settings.search.ocr_enabled
        && settings.search.index_content
        && ocr_tool_ready(&state.ocr_availability, &settings.search.ocr_languages);
    let options = IndexOptions {
        include_content: settings.search.index_content,
        max_file_size_mb: u64::from(settings.search.max_file_size_mb.max(1)),
        max_text_kb: settings.search.max_text_kb.max(1) as usize,
        ocr_enabled,
        ocr_languages: settings.search.ocr_languages.clone(),
    };
    let key = path_key(&path);
    let cancel = Arc::new(AtomicBool::new(false));
    let tx = state.tx.clone();
    let paths = state.paths.clone();
    log_event(
        state,
        LogLevel::Info,
        &format!(
            "index started: folder={} include_content={} ocr_enabled={}",
            path.display(),
            options.include_content,
            options.ocr_enabled
        ),
    );
    state.search_indexing = true;
    state.search_index_key = Some(key.clone());
    state.search_index_cancel = Some(Arc::clone(&cancel));
    state.search_index_progress = None;
    state.search_error = None;
    state.search_form_error = None;
    state.search_result = None;
    std::thread::spawn(move || {
        let result = (|| -> Result<(IndexReport, IndexStats), CoreError> {
            let mut index = SearchIndex::open(&paths, &path)?;
            let progress_tx = tx.clone();
            let progress_key = key.clone();
            let report = index.reindex(&options, &cancel, |progress| {
                let _ = progress_tx.send(WorkerEvent::SearchIndexProgress {
                    folder_key: progress_key.clone(),
                    progress,
                });
            })?;
            let stats = index.stats()?;
            Ok((report, stats))
        })();
        let _ = tx.send(WorkerEvent::SearchIndexDone {
            folder_key: key,
            result,
        });
    });
    true
}

/// Starts a background duplicate search for the selected folder.
///
/// The pass is read-only; Sorter's own data directory is skipped. Returns
/// `true` when a worker thread was spawned (the caller must start the timer).
fn spawn_duplicates(state: &mut AppState) -> bool {
    if state.search_indexing || state.search_running || state.dup_running {
        return false;
    }
    let Some(path) = state.selected.clone() else {
        return false;
    };
    let s = Strings::load(state.language);
    if !path.is_dir() {
        state.dup_error = Some(s.text("overview_error_missing"));
        state.dup_report = None;
        state.dup_has_run = false;
        state.dup_selected = None;
        return false;
    }
    if let Err(block) = state.guard.check(&path) {
        state.dup_error = Some(format!(
            "{}{}",
            s.get("sort_status_blocked"),
            block_reason_label(&s, block.reason())
        ));
        state.dup_report = None;
        state.dup_has_run = false;
        state.dup_selected = None;
        return false;
    }
    let key = path_key(&path);
    let cancel = Arc::new(AtomicBool::new(false));
    log_event(
        state,
        LogLevel::Info,
        &format!("duplicates started: folder={}", path.display()),
    );
    state.dup_request_id = state.dup_request_id.wrapping_add(1);
    let request_id = state.dup_request_id;
    let tx = state.tx.clone();
    let data_root = state.paths.root.clone();
    state.dup_running = true;
    state.dup_request_key = Some(key.clone());
    state.dup_cancel = Some(Arc::clone(&cancel));
    state.dup_progress = None;
    state.dup_report = None;
    state.dup_has_run = true;
    state.dup_display_limit = SEARCH_UI_PAGE;
    state.dup_selected = None;
    state.dup_last_click = None;
    state.dup_error = None;
    state.dup_result = None;
    let folder_key = key.clone();
    std::thread::spawn(move || {
        let progress_tx = tx.clone();
        let progress_key = folder_key.clone();
        let mut progress = |event: DuplicateProgress| {
            let _ = progress_tx.send(WorkerEvent::DuplicatesProgress {
                request_id,
                folder_key: progress_key.clone(),
                progress: event,
            });
        };
        let result = find_duplicates(&path, Some(&data_root), &cancel, &mut progress);
        let _ = tx.send(WorkerEvent::DuplicatesDone {
            request_id,
            folder_key,
            result,
        });
    });
    true
}

/// Validates the current form and starts a fresh search (new results page).
fn spawn_search_from_form(state: &mut AppState) -> bool {
    if state.search_indexing || state.search_running || state.search_stats_loading {
        return false;
    }
    let Some(path) = state.selected.clone() else {
        return false;
    };
    let s = Strings::load(state.language);
    if !path.is_dir() {
        state.search_error = Some(s.text("overview_error_missing"));
        state.search_results = None;
        state.search_has_run = false;
        return false;
    }
    if let Err(block) = state.guard.check(&path) {
        state.search_error = Some(format!(
            "{}{}",
            s.get("sort_status_blocked"),
            block_reason_label(&s, block.reason())
        ));
        state.search_results = None;
        state.search_has_run = false;
        return false;
    }
    if state.search_query.trim().is_empty() {
        state.search_results = None;
        state.search_last_query = None;
        state.search_has_run = false;
        state.search_error = None;
        state.search_form_error = None;
        state.search_selected = None;
        state.search_last_click = None;
        return false;
    }
    let query = match build_search_query(state, SEARCH_FETCH_STEP) {
        Ok(query) => query,
        Err(message) => {
            state.search_form_error = Some(message);
            state.search_error = None;
            state.search_results = None;
            state.search_has_run = false;
            state.search_selected = None;
            state.search_last_click = None;
            return false;
        }
    };
    state.search_form_error = None;
    state.search_error = None;
    begin_search(state, path, query, false)
}

fn rerun_search_if_active(state: &mut AppState) -> bool {
    if !state.search_has_run || state.search_query.trim().is_empty() {
        return false;
    }
    spawn_search_from_form(state)
}

fn begin_search(
    state: &mut AppState,
    path: PathBuf,
    query: SearchQuery,
    preserve_results: bool,
) -> bool {
    if state.search_indexing || state.search_running {
        return false;
    }
    let key = path_key(&path);
    let cancel = Arc::new(AtomicBool::new(false));
    state.search_request_id = state.search_request_id.wrapping_add(1);
    let request_id = state.search_request_id;
    let tx = state.tx.clone();
    let paths = state.paths.clone();
    log_event(
        state,
        LogLevel::Debug,
        &format!(
            "search started: folder={} mode={:?} match={:?} regex={} case_sensitive={} include_ocr={} limit={}",
            path.display(),
            query.mode,
            query.match_mode,
            query.regex,
            query.case_sensitive,
            query.include_ocr,
            query.limit
        ),
    );
    state.search_running = true;
    state.search_request_key = Some(key.clone());
    state.search_cancel = Some(Arc::clone(&cancel));
    state.search_progress = None;
    state.search_error = None;
    state.search_result = None;
    state.search_has_run = true;
    state.search_last_query = Some(query.clone());
    state.search_last_click = None;
    if !preserve_results {
        state.search_selected = None;
        state.search_results = None;
        state.search_display_limit = SEARCH_UI_PAGE;
    }
    let folder_key = key.clone();
    std::thread::spawn(move || {
        let outcome = (|| -> Result<SearchOutcome, CoreError> {
            let index = SearchIndex::open(&paths, &path)?;
            let stats = index.stats()?;
            if stats.files == 0 {
                return Ok(SearchOutcome::IndexEmpty { stats });
            }
            let progress_tx = tx.clone();
            let progress_key = folder_key.clone();
            let mut progress = |progress: SearchProgress| {
                let _ = progress_tx.send(WorkerEvent::SearchProgress {
                    request_id,
                    folder_key: progress_key.clone(),
                    progress,
                });
            };
            let results = index.search(&query, &cancel, &mut progress)?;
            Ok(SearchOutcome::Done { results, stats })
        })();
        let _ = tx.send(WorkerEvent::SearchDone {
            request_id,
            folder_key,
            result: outcome,
        });
    });
    true
}

fn search_hit_at(state: &AppState, index: i32) -> Option<SearchHit> {
    if index < 0 {
        return None;
    }
    let results = state.search_results.as_ref()?;
    results
        .hits
        .iter()
        .take(state.search_display_limit)
        .nth(index as usize)
        .cloned()
}

fn selected_search_hit(state: &AppState) -> Option<SearchHit> {
    let path = state.search_selected.as_ref()?;
    let results = state.search_results.as_ref()?;
    results.hits.iter().find(|hit| &hit.path == path).cloned()
}

fn format_search_core_error(s: &Strings, err: &CoreError) -> String {
    match err {
        CoreError::InvalidInput(message) if message.starts_with("invalid regex:") => {
            let detail = message.trim_start_matches("invalid regex:").trim();
            s.format("search_invalid_regex", &[("msg", detail)])
        }
        CoreError::InvalidInput(message) => s.format("search_invalid_query", &[("msg", message)]),
        _ => s.format("search_error", &[("msg", &err.to_string())]),
    }
}

fn copy_to_clipboard(clipboard: &mut Option<arboard::Clipboard>, text: &str) -> Result<(), String> {
    if clipboard.is_none() {
        *clipboard = Some(arboard::Clipboard::new().map_err(|err| err.to_string())?);
    }
    clipboard
        .as_mut()
        .expect("clipboard was initialized above")
        .set_text(text.to_owned())
        .map_err(|err| err.to_string())
}

fn format_overview_error(s: &Strings, err: &CoreError) -> String {
    match err {
        CoreError::Io(io) if io.kind() == std::io::ErrorKind::PermissionDenied => {
            s.format("overview_error_access", &[("msg", &io.to_string())])
        }
        _ => s.format("overview_error_read", &[("msg", &err.to_string())]),
    }
}

/// Synchronizes per-user OS autostart entries with the in-memory config.
/// Errors are stored for display in Settings; file operations are unaffected.
fn sync_autostart_state(state: &mut AppState) {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(err) => {
            state.autostart_error = Some(format!("executable path: {err}"));
            return;
        }
    };
    match autostart::sync_autostart(&state.paths, &state.config, &exe, state.portable) {
        Ok(desired) => {
            state.autostart_error = None;
            log_event(
                state,
                LogLevel::Info,
                &format!(
                    "autostart synced: logon={} scheduled={}",
                    desired.logon,
                    desired.schedules.len()
                ),
            );
        }
        Err(err) => {
            log_event(
                state,
                LogLevel::Error,
                &format!("autostart sync failed: {err}"),
            );
            state.autostart_error = Some(err);
        }
    }
}

fn persist(state: &mut AppState) -> bool {
    match save_config(&state.paths.config_file(), &state.config) {
        Ok(()) => {
            state.saved_config = state.config.clone();
            state.settings_save_error = None;
            log_event(
                state,
                LogLevel::Debug,
                &format!("config saved: folders={}", state.config.folders.len()),
            );
            true
        }
        Err(err) => {
            log_event(
                state,
                LogLevel::Error,
                &format!("config save failed: {err}"),
            );
            let text = format_error(state.language, &err);
            state.settings_save_error = Some(text.clone());
            state.result = Some((text, 3));
            false
        }
    }
}

/// Keeps the debounced-save flags in sync with the difference between the
/// in-memory config and the last successfully saved config.
fn sync_settings_dirty(state: &mut AppState) {
    let was_dirty = state.settings_dirty || state.settings_dirty_since.is_some();
    let dirty = state.config != state.saved_config;
    state.settings_dirty = dirty;
    if dirty {
        if state.settings_dirty_since.is_none() {
            state.settings_dirty_since = Some(Instant::now());
        }
        state.settings_saved_note = false;
        state.settings_save_error = None;
    } else {
        state.settings_dirty_since = None;
        if was_dirty {
            state.settings_saved_note = true;
        }
    }
}

fn flush_settings_save(state: &mut AppState) {
    if state.settings_dirty || state.settings_dirty_since.is_some() {
        state.settings_dirty = false;
        state.settings_dirty_since = None;
        let ok = persist(state);
        state.settings_saved_note = ok;
    }
}

fn apply_glob_edit(state: &mut AppState, include: bool, text: &str) {
    if state.settings_general {
        return;
    }
    let Some(path) = state.selected.clone() else {
        return;
    };
    let s = Strings::load(state.language);
    match parse_globs(text) {
        Ok(globs) => {
            if include {
                state.settings_errors.include = None;
            } else {
                state.settings_errors.exclude = None;
            }
            let changed = {
                let settings = state.config.ensure_folder(&path);
                let target = if include {
                    &mut settings.include_globs
                } else {
                    &mut settings.exclude_globs
                };
                if *target != globs {
                    *target = globs;
                    true
                } else {
                    false
                }
            };
            if changed {
                sync_settings_dirty(state);
                invalidate_plan(state, "sort_settings_changed");
            }
        }
        Err(()) => {
            let saved = state
                .saved_config
                .folder(&path)
                .map(|settings| {
                    if include {
                        settings.include_globs.clone()
                    } else {
                        settings.exclude_globs.clone()
                    }
                })
                .unwrap_or_default();
            if let Some(settings) = state.config.folder_mut(&path) {
                if include {
                    settings.include_globs = saved;
                } else {
                    settings.exclude_globs = saved;
                }
            }
            sync_settings_dirty(state);
            let message = s.text("settings_globs_error");
            if include {
                state.settings_errors.include = Some(message);
            } else {
                state.settings_errors.exclude = Some(message);
            }
        }
    }
}

fn apply_number_edit(state: &mut AppState, size: bool, text: &str) {
    if state.settings_general {
        return;
    }
    let Some(path) = state.selected.clone() else {
        return;
    };
    let s = Strings::load(state.language);
    if size {
        match parse_number(text, 1, 512) {
            Some(value) => {
                state.settings_errors.max_size = None;
                let changed = {
                    let settings = state.config.ensure_folder(&path);
                    if settings.search.max_file_size_mb != value {
                        settings.search.max_file_size_mb = value;
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    sync_settings_dirty(state);
                }
            }
            None => {
                let saved = state
                    .saved_config
                    .folder(&path)
                    .map(|settings| settings.search.max_file_size_mb)
                    .unwrap_or(20);
                if let Some(settings) = state.config.folder_mut(&path) {
                    settings.search.max_file_size_mb = saved;
                }
                sync_settings_dirty(state);
                state.settings_errors.max_size = Some(s.text("settings_max_size_error"));
            }
        }
    } else {
        match parse_number(text, 16, 4096) {
            Some(value) => {
                state.settings_errors.max_text = None;
                let changed = {
                    let settings = state.config.ensure_folder(&path);
                    if settings.search.max_text_kb != value {
                        settings.search.max_text_kb = value;
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    sync_settings_dirty(state);
                }
            }
            None => {
                let saved = state
                    .saved_config
                    .folder(&path)
                    .map(|settings| settings.search.max_text_kb)
                    .unwrap_or(256);
                if let Some(settings) = state.config.folder_mut(&path) {
                    settings.search.max_text_kb = saved;
                }
                sync_settings_dirty(state);
                state.settings_errors.max_text = Some(s.text("settings_max_text_error"));
            }
        }
    }
}

fn apply_policy_choice(state: &mut AppState, path: &Path, policy: ConflictPolicy) {
    let changed = {
        let settings = state.config.ensure_folder(path);
        if settings.conflict_policy != policy {
            settings.conflict_policy = policy;
            true
        } else {
            false
        }
    };
    if changed {
        invalidate_plan(state, "sort_policy_changed");
        if persist(state) {
            state.settings_saved_note = true;
            state.settings_save_error = None;
        }
        log_event(
            state,
            LogLevel::Info,
            &format!(
                "conflict policy changed: folder={} policy={:?}",
                path.display(),
                policy
            ),
        );
    }
}

fn apply_conflict_choice(state: &mut AppState, choice: ConflictChoice, apply_to_all: bool) {
    let Some(plan) = state.plan.clone() else {
        return;
    };
    let mut updated = (*plan).clone();
    let Some(index) = updated
        .items
        .iter()
        .position(|item| item.resolution == Resolution::Pending)
    else {
        return;
    };
    match updated.resolve_conflict(index, choice, apply_to_all) {
        Ok(()) => {
            let pending = updated.pending_conflicts();
            state.plan = Some(Arc::new(updated));
            state.result = None;
            log_event(
                state,
                LogLevel::Info,
                &format!(
                    "ask conflict resolved: choice={choice:?} apply_all={apply_to_all} pending={pending}"
                ),
            );
        }
        Err(err) => {
            state.plan = Some(Arc::new(updated));
            let text = format_error(state.language, &err);
            log_event(
                state,
                LogLevel::Warn,
                &format!("conflict resolution failed: {err}"),
            );
            state.result = Some((text, 3));
        }
    }
}

fn choice_from_index(choice: i32) -> ConflictChoice {
    match choice {
        0 => ConflictChoice::Rename,
        1 => ConflictChoice::Skip,
        _ => ConflictChoice::Overwrite,
    }
}

fn batch_overwrite_count(plan: &BatchSortPlan) -> usize {
    plan.ready_plans()
        .filter(|folder_plan| folder_plan.policy == ConflictPolicy::Overwrite)
        .map(|folder_plan| {
            folder_plan
                .items
                .iter()
                .filter(|item| item.resolution == Resolution::Overwrite)
                .count()
        })
        .sum()
}

fn apply_batch_conflict_choice(state: &mut AppState, choice: ConflictChoice, apply_to_all: bool) {
    let Some(plan) = state.batch_plan.clone() else {
        return;
    };
    let mut updated = (*plan).clone();
    let Some((folder_index, item_index)) = updated.first_pending_conflict() else {
        return;
    };
    match updated.resolve_conflict(folder_index, item_index, choice, apply_to_all) {
        Ok(()) => {
            let pending = updated.pending_conflicts();
            state.batch_plan = Some(Arc::new(updated));
            state.result = None;
            log_event(
                state,
                LogLevel::Info,
                &format!(
                    "batch ask conflict resolved: choice={choice:?} apply_all={apply_to_all} pending={pending}"
                ),
            );
        }
        Err(err) => {
            state.batch_plan = Some(Arc::new(updated));
            let text = format_error(state.language, &err);
            log_event(
                state,
                LogLevel::Warn,
                &format!("batch conflict resolution failed: {err}"),
            );
            state.result = Some((text, 3));
        }
    }
}

fn log_event(state: &AppState, level: LogLevel, message: &str) {
    logging::log(
        &state.paths,
        &state.config.advanced.log_level,
        level,
        message,
    );
}

fn invalidate_plan(state: &mut AppState, message_key: &str) {
    let had_single = state.plan.take().is_some();
    let had_batch = state.batch_plan.take().is_some();
    if had_single || had_batch {
        let s = Strings::load(state.language);
        state.result = Some((s.text(message_key), 2));
        state.progress_done = 0;
        state.progress_total = 0;
        state.progress_current = None;
    }
}

fn update_lang_mismatch(state: &mut AppState) {
    let mismatch = match &state.selected {
        Some(path) if path.is_dir() => {
            let language = state
                .config
                .folder(path)
                .map(|settings| settings.folder_language)
                .unwrap_or_default();
            folder_has_other_language_folders(path, language)
        }
        _ => false,
    };
    state.lang_mismatch = mismatch;
}

fn sync_settings_text(app: &AppWindow, state: &AppState) {
    if let Some(path) = &state.selected {
        let settings = state
            .config
            .folder(path)
            .cloned()
            .unwrap_or_else(|| FolderSettings::new(path));
        app.set_settings_include_text(SharedString::from(format_globs(&settings.include_globs)));
        app.set_settings_exclude_text(SharedString::from(format_globs(&settings.exclude_globs)));
        app.set_settings_max_size_text(SharedString::from(
            settings.search.max_file_size_mb.to_string(),
        ));
        app.set_settings_max_text_text(SharedString::from(settings.search.max_text_kb.to_string()));
        app.set_settings_autosort_schedule_text(SharedString::from(
            settings.autosort.schedule.clone(),
        ));
    } else {
        app.set_settings_include_text(SharedString::default());
        app.set_settings_exclude_text(SharedString::default());
        app.set_settings_max_size_text(SharedString::default());
        app.set_settings_max_text_text(SharedString::default());
        app.set_settings_autosort_schedule_text(SharedString::from("daily@03:00"));
    }
}

fn show_confirm(app: &AppWindow, title: &str, message: &str, ok_label: &str, cancel_label: &str) {
    app.set_confirm_title(SharedString::from(title));
    app.set_confirm_message(SharedString::from(message));
    app.set_confirm_ok_label(SharedString::from(ok_label));
    app.set_confirm_cancel_label(SharedString::from(cancel_label));
    app.set_confirm_visible(true);
}

fn simple_key(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

fn journal_filter_paths(operations: &[OperationRecord]) -> Vec<Option<PathBuf>> {
    let mut paths: Vec<PathBuf> = Vec::new();
    for op in operations {
        let key = simple_key(&op.parent);
        if !paths.iter().any(|path| simple_key(path) == key) {
            paths.push(op.parent.clone());
        }
    }
    paths.sort_by_key(|path| path.to_string_lossy().to_lowercase());
    let mut result = vec![None];
    result.extend(paths.into_iter().map(Some));
    result
}

fn filtered_journal_ops(state: &AppState) -> Vec<&OperationRecord> {
    state
        .operations
        .iter()
        .filter(|op| match &state.journal_filter_key {
            None => true,
            Some(key) => &simple_key(&op.parent) == key,
        })
        .collect()
}

fn normalize_journal_selection(state: &mut AppState) {
    let ids: Vec<String> = filtered_journal_ops(state)
        .iter()
        .map(|op| op.id.clone())
        .collect();
    let keep = state
        .journal_selected_id
        .as_ref()
        .is_some_and(|selected| ids.iter().any(|id| id == selected));
    if !keep {
        state.journal_selected_id = ids.first().cloned();
    }
}

fn reload_journal(state: &mut AppState) {
    match state.journal.list_operations() {
        Ok(ops) => {
            state.operations = ops;
            state.journal_error = None;
        }
        Err(err) => {
            state.journal_error = Some(format_error(state.language, &err));
        }
    }
    if let Some(key) = state.journal_filter_key.clone() {
        if !state
            .operations
            .iter()
            .any(|op| simple_key(&op.parent) == key)
        {
            state.journal_filter_key = None;
        }
    }
    normalize_journal_selection(state);
}

fn saved_folders(config: &AppConfig) -> Vec<PathBuf> {
    config
        .folders
        .values()
        .filter(|folder| !folder.path.as_os_str().is_empty())
        .map(|folder| folder.path.clone())
        .collect()
}

fn selected_batch_folders(state: &AppState) -> Vec<PathBuf> {
    saved_folders(&state.config)
        .into_iter()
        .filter(|path| state.batch_selected.contains(&path_key(path)))
        .collect()
}

fn folder_label(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn unique_folder_labels(folders: &[PathBuf]) -> Vec<String> {
    let labels: Vec<String> = folders.iter().map(|path| folder_label(path)).collect();
    let lower: Vec<String> = labels.iter().map(|label| label.to_lowercase()).collect();
    labels
        .iter()
        .enumerate()
        .map(|(index, label)| {
            let duplicates = lower.iter().filter(|other| **other == lower[index]).count();
            if duplicates > 1 {
                folders[index].to_string_lossy().into_owned()
            } else {
                label.clone()
            }
        })
        .collect()
}

fn theme_index(theme: Theme) -> i32 {
    match theme {
        Theme::System => 0,
        Theme::Light => 1,
        Theme::Dark => 2,
    }
}

fn theme_from_index(index: i32) -> Theme {
    match index {
        1 => Theme::Light,
        2 => Theme::Dark,
        _ => Theme::System,
    }
}

fn theme_name(theme: Theme) -> &'static str {
    match theme {
        Theme::System => "system",
        Theme::Light => "light",
        Theme::Dark => "dark",
    }
}

fn resolve_dark(theme: Theme, system_dark: bool) -> bool {
    match theme {
        Theme::System => system_dark,
        Theme::Light => false,
        Theme::Dark => true,
    }
}

fn apply_theme(app: &AppWindow, theme: Theme) {
    let system_dark = app.global::<AppPalette>().get_system_dark();
    app.global::<AppPalette>()
        .set_dark(resolve_dark(theme, system_dark));
}

fn policy_from_index(index: i32) -> ConflictPolicy {
    match index {
        1 => ConflictPolicy::Rename,
        2 => ConflictPolicy::Skip,
        3 => ConflictPolicy::Overwrite,
        _ => ConflictPolicy::Ask,
    }
}

fn policy_index(policy: ConflictPolicy) -> i32 {
    match policy {
        ConflictPolicy::Ask => 0,
        ConflictPolicy::Rename => 1,
        ConflictPolicy::Skip => 2,
        ConflictPolicy::Overwrite => 3,
    }
}

fn date_index(source: DateSource) -> i32 {
    match source {
        DateSource::Modified => 0,
        DateSource::Created => 1,
        DateSource::Accessed => 2,
        DateSource::Exif => 3,
    }
}

fn folder_language_from_index(index: i32) -> FolderLanguage {
    match index {
        1 => FolderLanguage::En,
        _ => FolderLanguage::Ru,
    }
}

fn folder_lang_index(language: FolderLanguage) -> i32 {
    match language {
        FolderLanguage::Ru => 0,
        FolderLanguage::En => 1,
    }
}

fn apply_events(state: &mut AppState, events: Vec<WorkerEvent>) {
    for event in events {
        match event {
            WorkerEvent::AnalyzeProgress(progress) => {
                state.progress_done = progress.done;
                state.progress_total = progress.total;
                state.progress_current = progress.current;
            }
            WorkerEvent::BatchAnalyzeProgress(progress) => {
                state.progress_done = progress.done;
                state.progress_total = progress.total;
                let label = folder_label(&progress.folder);
                let mut text = format!(
                    "{}/{} · {}",
                    progress.folder_index + 1,
                    progress.folders_total,
                    label
                );
                if let Some(current) = &progress.current {
                    text.push_str(" · ");
                    text.push_str(current);
                }
                state.progress_current = Some(text);
            }
            WorkerEvent::PlanDone(Ok(plan)) => {
                let summary = plan.summary();
                let items = plan.items.len();
                let folder = plan.parent.clone();
                state.plan = Some(Arc::new(plan));
                state.batch_plan = None;
                state.job = None;
                state.cancel = None;
                state.progress_done = 0;
                state.progress_total = 0;
                state.progress_current = None;
                state.result = None;
                log_event(
                    state,
                    LogLevel::Info,
                    &format!(
                        "sort plan ready: folder={} items={} to_move={} conflicts={} pending={} skipped={}",
                        folder.display(),
                        items,
                        summary.to_move,
                        summary.conflicts_total,
                        summary.conflicts_pending,
                        summary.skipped_scan + summary.skipped_plan
                    ),
                );
            }
            WorkerEvent::PlanDone(Err(CoreError::Cancelled)) => {
                state.plan = None;
                state.batch_plan = None;
                state.job = None;
                state.cancel = None;
                state.progress_done = 0;
                state.progress_total = 0;
                state.progress_current = None;
                let s = Strings::load(state.language);
                state.result = Some((s.text("sort_analyze_cancelled"), 2));
                log_event(state, LogLevel::Info, "sort analyze cancelled");
            }
            WorkerEvent::PlanDone(Err(err)) => {
                state.plan = None;
                state.batch_plan = None;
                state.job = None;
                state.cancel = None;
                state.progress_done = 0;
                state.progress_total = 0;
                state.progress_current = None;
                state.result = Some((format_error(state.language, &err), 3));
                log_event(
                    state,
                    LogLevel::Error,
                    &format!("sort analyze failed: {err}"),
                );
            }
            WorkerEvent::BatchPlanDone(Ok(plan)) => {
                let summary = plan.summary();
                let entries = plan.entries.len();
                let ready = plan.ready_folders();
                let failed = plan.failed_folders();
                state.plan = None;
                state.batch_plan = Some(Arc::new(plan));
                state.job = None;
                state.cancel = None;
                state.progress_done = 0;
                state.progress_total = 0;
                state.progress_current = None;
                state.result = None;
                log_event(
                    state,
                    LogLevel::Info,
                    &format!(
                        "batch sort plan ready: folders={} ready={} failed={} items={} to_move={} pending={}",
                        entries,
                        ready,
                        failed,
                        summary.items,
                        summary.to_move,
                        summary.conflicts_pending
                    ),
                );
            }
            WorkerEvent::BatchPlanDone(Err(CoreError::Cancelled)) => {
                state.plan = None;
                state.batch_plan = None;
                state.job = None;
                state.cancel = None;
                state.progress_done = 0;
                state.progress_total = 0;
                state.progress_current = None;
                let s = Strings::load(state.language);
                state.result = Some((s.text("sort_batch_analyze_cancelled"), 2));
                log_event(state, LogLevel::Info, "batch sort analyze cancelled");
            }
            WorkerEvent::BatchPlanDone(Err(err)) => {
                state.plan = None;
                state.batch_plan = None;
                state.job = None;
                state.cancel = None;
                state.progress_done = 0;
                state.progress_total = 0;
                state.progress_current = None;
                state.result = Some((format_error(state.language, &err), 3));
                log_event(
                    state,
                    LogLevel::Error,
                    &format!("batch sort analyze failed: {err}"),
                );
            }
            WorkerEvent::Progress(progress) => {
                state.progress_done = progress.done;
                state.progress_total = progress.total;
                state.progress_current = progress.current;
            }
            WorkerEvent::BatchProgress(progress) => {
                state.progress_done = progress.done;
                state.progress_total = progress.total;
                let label = folder_label(&progress.folder);
                let mut text = format!(
                    "{}/{} · {}",
                    progress.folder_index + 1,
                    progress.folders_total,
                    label
                );
                if let Some(current) = &progress.current {
                    text.push_str(" · ");
                    text.push_str(current);
                }
                state.progress_current = Some(text);
            }
            WorkerEvent::ExecuteDone(Ok(operation)) => {
                let moved = operation
                    .items
                    .iter()
                    .filter(|item| item.state == ItemState::Moved)
                    .count();
                let failed = operation
                    .items
                    .iter()
                    .filter(|item| {
                        item.state == ItemState::Failed
                            || item
                                .attachments
                                .iter()
                                .any(|attachment| attachment.state == ItemState::Failed)
                    })
                    .count();
                log_event(
                    state,
                    if failed > 0 {
                        LogLevel::Warn
                    } else {
                        LogLevel::Info
                    },
                    &format!(
                        "sort done: op={} status={:?} moved={} failed={}",
                        operation.id, operation.status, moved, failed
                    ),
                );
                state.plan = None;
                state.batch_plan = None;
                state.job = None;
                state.cancel = None;
                state.progress_done = 0;
                state.progress_total = 0;
                state.progress_current = None;
                state.result = Some(format_operation_result(state.language, &operation));
                reload_journal(state);
                state.journal_selected_id = Some(operation.id.clone());
                normalize_journal_selection(state);
                // The overview and search results reflect the file system:
                // rescan or re-index on the next visit.
                reset_overview_state(state);
                reset_search_state(state);
            }
            WorkerEvent::ExecuteDone(Err(err)) => {
                state.job = None;
                state.cancel = None;
                state.progress_done = 0;
                state.progress_total = 0;
                state.progress_current = None;
                state.result = Some((format_error(state.language, &err), 3));
                log_event(
                    state,
                    LogLevel::Error,
                    &format!("sort execute failed: {err}"),
                );
            }
            WorkerEvent::BatchExecuteDone(Ok(report)) => {
                let operations = report.operations().count();
                let errors = report.folder_errors();
                log_event(
                    state,
                    if errors > 0 || report.cancelled {
                        LogLevel::Warn
                    } else {
                        LogLevel::Info
                    },
                    &format!(
                        "batch sort done: folders={} ops={} errors={} cancelled={}",
                        report.folders.len(),
                        operations,
                        errors,
                        report.cancelled
                    ),
                );
                state.plan = None;
                state.batch_plan = None;
                state.job = None;
                state.cancel = None;
                state.progress_done = 0;
                state.progress_total = 0;
                state.progress_current = None;
                state.result = Some(format_batch_result(state.language, &report));
                reload_journal(state);
                if let Some(op_id) =
                    report
                        .folders
                        .iter()
                        .rev()
                        .find_map(|folder| match &folder.outcome {
                            BatchExecutionOutcome::Executed(operation) => {
                                Some(operation.id.clone())
                            }
                            _ => None,
                        })
                {
                    state.journal_selected_id = Some(op_id);
                }
                normalize_journal_selection(state);
                reset_overview_state(state);
                reset_search_state(state);
            }
            WorkerEvent::BatchExecuteDone(Err(err)) => {
                state.job = None;
                state.cancel = None;
                state.progress_done = 0;
                state.progress_total = 0;
                state.progress_current = None;
                state.result = Some((format_error(state.language, &err), 3));
                log_event(
                    state,
                    LogLevel::Error,
                    &format!("batch sort execute failed: {err}"),
                );
            }
            WorkerEvent::UndoDone(Ok(operation)) => {
                log_event(
                    state,
                    LogLevel::Info,
                    &format!(
                        "undo done: op={} status={:?} restored={}",
                        operation.id,
                        operation.status,
                        operation
                            .items
                            .iter()
                            .filter(|item| item.state == ItemState::Undone)
                            .count()
                    ),
                );
                state.job = None;
                state.cancel = None;
                state.progress_done = 0;
                state.progress_total = 0;
                state.progress_current = None;
                state.journal_result = Some(format_undo_result(state.language, &operation));
                reload_journal(state);
                state.journal_selected_id = Some(operation.id.clone());
                normalize_journal_selection(state);
                reset_overview_state(state);
                reset_search_state(state);
            }
            WorkerEvent::UndoDone(Err(err)) => {
                state.job = None;
                state.cancel = None;
                state.progress_done = 0;
                state.progress_total = 0;
                state.progress_current = None;
                state.journal_result = Some((format_error(state.language, &err), 3));
                log_event(state, LogLevel::Error, &format!("undo failed: {err}"));
                reload_journal(state);
                reset_overview_state(state);
                reset_search_state(state);
            }
            WorkerEvent::OverviewDone { folder_key, result } => {
                if state.overview_request_key.as_deref() == Some(folder_key.as_str()) {
                    state.overview_loading = false;
                    state.overview_request_key = None;
                    match result {
                        Ok(tree) => {
                            let years = tree.years.len();
                            let items = tree.item_count;
                            state.overview_error = None;
                            state.overview_loaded_key = Some(folder_key);
                            apply_overview_tree(state, tree);
                            log_event(
                                state,
                                LogLevel::Debug,
                                &format!("overview loaded: years={years} items={items}"),
                            );
                        }
                        Err(err) => {
                            let s = Strings::load(state.language);
                            state.overview = None;
                            state.overview_loaded_key = None;
                            state.overview_selected_day = None;
                            state.overview_day = None;
                            state.overview_selected_entry = None;
                            state.overview_error = Some(format_overview_error(&s, &err));
                            log_event(
                                state,
                                LogLevel::Warn,
                                &format!("overview scan failed: {err}"),
                            );
                        }
                    }
                }
            }
            WorkerEvent::SearchStatsDone { folder_key, result } => {
                if state.search_stats_request_key.as_deref() == Some(folder_key.as_str()) {
                    state.search_stats_loading = false;
                    state.search_stats_request_key = None;
                    let s = Strings::load(state.language);
                    match result {
                        Ok(stats) => {
                            state.search_stats = Some(stats);
                            state.search_stats_key = Some(folder_key);
                            state.search_error = None;
                        }
                        Err(err) => {
                            state.search_stats = None;
                            state.search_stats_key = None;
                            state.search_error =
                                Some(s.format("search_index_error", &[("msg", &err.to_string())]));
                            log_event(
                                state,
                                LogLevel::Warn,
                                &format!("search stats failed: {err}"),
                            );
                        }
                    }
                }
            }
            WorkerEvent::SearchIndexProgress {
                folder_key,
                progress,
            } => {
                if state.search_indexing
                    && state.search_index_key.as_deref() == Some(folder_key.as_str())
                {
                    state.search_index_progress = Some(progress);
                }
            }
            WorkerEvent::SearchIndexDone { folder_key, result } => {
                if state.search_indexing
                    && state.search_index_key.as_deref() == Some(folder_key.as_str())
                {
                    state.search_indexing = false;
                    state.search_index_key = None;
                    state.search_index_cancel = None;
                    state.search_index_progress = None;
                    let s = Strings::load(state.language);
                    match result {
                        Ok((report, stats)) => {
                            log_event(
                                state,
                                if report.errors > 0 || report.cancelled {
                                    LogLevel::Warn
                                } else {
                                    LogLevel::Info
                                },
                                &format!(
                                    "index done: files={} changed={} extracted={} unchanged={} removed={} errors={} cancelled={} ocr_timed_out={}",
                                    report.total_files,
                                    report.added_or_updated,
                                    report.extracted,
                                    report.unchanged,
                                    report.removed,
                                    report.errors,
                                    report.cancelled,
                                    report.ocr_timed_out
                                ),
                            );
                            state.search_stats = Some(stats);
                            state.search_stats_key = Some(folder_key);
                            state.search_stats_loading = false;
                            state.search_stats_request_key = None;
                            state.search_error = None;
                            let (text, kind) = format_index_report(&s, &report);
                            state.search_result = Some((text, kind));
                            if state.search_has_run && state.search_last_query.is_some() {
                                let _ = spawn_search_from_form(state);
                            }
                        }
                        Err(err) => {
                            log_event(state, LogLevel::Error, &format!("index failed: {err}"));
                            state.search_error =
                                Some(s.format("search_index_error", &[("msg", &err.to_string())]));
                        }
                    }
                }
            }
            WorkerEvent::SearchProgress {
                request_id,
                folder_key,
                progress,
            } => {
                if state.search_running
                    && state.search_request_id == request_id
                    && state.search_request_key.as_deref() == Some(folder_key.as_str())
                {
                    state.search_progress = Some(progress);
                }
            }
            WorkerEvent::SearchDone {
                request_id,
                folder_key,
                result,
            } => {
                let current = state.search_running
                    && state.search_request_id == request_id
                    && state.search_request_key.as_deref() == Some(folder_key.as_str());
                if !current {
                    continue;
                }
                state.search_running = false;
                state.search_request_key = None;
                state.search_cancel = None;
                state.search_progress = None;
                let s = Strings::load(state.language);
                match result {
                    Ok(SearchOutcome::Done { results, stats }) => {
                        // Never log the query text — only counts and options.
                        log_event(
                            state,
                            LogLevel::Debug,
                            &format!(
                                "search done: matches={} returned={}",
                                results.total_matches,
                                results.hits.len()
                            ),
                        );
                        state.search_stats = Some(stats);
                        state.search_stats_key = Some(folder_key);
                        state.search_stats_loading = false;
                        state.search_stats_request_key = None;
                        state.search_error = None;
                        state.search_display_limit =
                            state.search_display_limit.min(results.hits.len());
                        state.search_results = Some(results);
                    }
                    Ok(SearchOutcome::IndexEmpty { stats }) => {
                        log_event(state, LogLevel::Debug, "search skipped: the index is empty");
                        state.search_stats = Some(stats);
                        state.search_stats_key = Some(folder_key);
                        state.search_stats_loading = false;
                        state.search_stats_request_key = None;
                        state.search_error = None;
                        state.search_results = Some(SearchResults::default());
                        state.search_display_limit = 0;
                        state.search_selected = None;
                        state.search_last_click = None;
                    }
                    Err(CoreError::Cancelled) => {
                        log_event(state, LogLevel::Info, "search cancelled");
                        state.search_result = Some((s.text("search_cancelled"), 2));
                        if let Some(results) = state.search_results.as_ref() {
                            state.search_display_limit =
                                state.search_display_limit.min(results.hits.len());
                        } else {
                            state.search_has_run = false;
                        }
                    }
                    Err(err) => {
                        log_event(state, LogLevel::Warn, &format!("search failed: {err}"));
                        state.search_error = Some(format_search_core_error(&s, &err));
                        state.search_results = None;
                        state.search_has_run = false;
                        state.search_display_limit = SEARCH_UI_PAGE;
                        state.search_selected = None;
                        state.search_last_click = None;
                    }
                }
            }
            WorkerEvent::DuplicatesProgress {
                request_id,
                folder_key,
                progress,
            } => {
                if state.dup_running
                    && state.dup_request_id == request_id
                    && state.dup_request_key.as_deref() == Some(folder_key.as_str())
                {
                    state.dup_progress = Some(progress);
                }
            }
            WorkerEvent::DuplicatesDone {
                request_id,
                folder_key,
                result,
            } => {
                let current = state.dup_running
                    && state.dup_request_id == request_id
                    && state.dup_request_key.as_deref() == Some(folder_key.as_str());
                if !current {
                    continue;
                }
                state.dup_running = false;
                state.dup_request_key = None;
                state.dup_cancel = None;
                state.dup_progress = None;
                let s = Strings::load(state.language);
                match result {
                    Ok(report) => {
                        log_event(
                            state,
                            if report.errors > 0 || report.cancelled {
                                LogLevel::Warn
                            } else {
                                LogLevel::Info
                            },
                            &format!(
                                "duplicates done: groups={} duplicate_files={} hashed={} empty={} errors={} cancelled={}",
                                report.groups.len(),
                                report.duplicate_files(),
                                report.hashed_files,
                                report.empty_files,
                                report.errors,
                                report.cancelled
                            ),
                        );
                        state.dup_error = None;
                        let (text, kind) = format_duplicate_report(&s, &report);
                        state.dup_result = Some((text, kind));
                        state.dup_report = Some(report);
                        state.dup_selected = None;
                        state.dup_last_click = None;
                        state.dup_display_limit = SEARCH_UI_PAGE;
                    }
                    Err(err) => {
                        log_event(state, LogLevel::Error, &format!("duplicates failed: {err}"));
                        state.dup_report = None;
                        state.dup_has_run = false;
                        state.dup_display_limit = SEARCH_UI_PAGE;
                        state.dup_selected = None;
                        state.dup_last_click = None;
                        state.dup_error = Some(s.format("dup_error", &[("msg", &err.to_string())]));
                    }
                }
            }
        }
    }
}

fn format_error(language: Language, err: &CoreError) -> String {
    let s = Strings::load(language);
    match err {
        CoreError::BlockedPath { reason, .. } => {
            format!(
                "{}{}",
                s.get("sort_status_blocked"),
                block_reason_label(&s, reason)
            )
        }
        _ => s.format("error_generic", &[("msg", &err.to_string())]),
    }
}

fn block_reason_label(s: &Strings, reason: &str) -> String {
    let key = format!("block_{reason}");
    s.get(&key).to_owned()
}

fn format_operation_result(language: Language, operation: &OperationRecord) -> (String, i32) {
    let s = Strings::load(language);
    let moved = operation
        .items
        .iter()
        .filter(|item| item.state == ItemState::Moved)
        .count();
    let skipped = operation
        .items
        .iter()
        .filter(|item| item.state == ItemState::Skipped)
        .count();
    let failed = operation
        .items
        .iter()
        .filter(|item| {
            item.state == ItemState::Failed
                || item
                    .attachments
                    .iter()
                    .any(|attachment| attachment.state == ItemState::Failed)
        })
        .count();
    let (key, kind) = match operation.status {
        OperationStatus::Completed => ("execute_result_done", 1),
        OperationStatus::Cancelled => ("execute_result_cancelled", 2),
        OperationStatus::Partial => ("execute_result_partial", 2),
        _ => ("execute_result_failed", 3),
    };
    let text = s.format(
        key,
        &[
            ("moved", &moved.to_string()),
            ("skipped", &skipped.to_string()),
            ("failed", &failed.to_string()),
        ],
    );
    (text, kind)
}

fn format_batch_result(language: Language, report: &BatchExecutionReport) -> (String, i32) {
    let s = Strings::load(language);
    let mut moved = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;
    let mut any_cancelled = report.cancelled;
    let mut any_partial = false;
    for operation in report.operations() {
        for item in &operation.items {
            match item.state {
                ItemState::Moved => moved += 1,
                ItemState::Skipped => skipped += 1,
                ItemState::Cancelled => any_cancelled = true,
                _ => {}
            }
            if item.state == ItemState::Failed
                || item
                    .attachments
                    .iter()
                    .any(|attachment| attachment.state == ItemState::Failed)
            {
                failed += 1;
            }
        }
        match operation.status {
            OperationStatus::Cancelled => any_cancelled = true,
            OperationStatus::Partial | OperationStatus::Failed => any_partial = true,
            _ => {}
        }
    }
    failed += report.folder_errors();
    let folders = report.folders.len();
    let (key, kind) = if any_cancelled {
        ("batch_execute_result_cancelled", 2)
    } else if failed == 0 && !any_partial {
        ("batch_execute_result_done", 1)
    } else if moved > 0 {
        ("batch_execute_result_partial", 2)
    } else {
        ("batch_execute_result_failed", 3)
    };
    let text = s.format(
        key,
        &[
            ("folders", &folders.to_string()),
            ("moved", &moved.to_string()),
            ("skipped", &skipped.to_string()),
            ("failed", &failed.to_string()),
        ],
    );
    (text, kind)
}

pub(crate) fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0usize;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

fn relative_path(parent: &Path, path: &Path) -> String {
    path.strip_prefix(parent)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn plan_skip_label(s: &Strings, reason: Option<PlanSkipReason>) -> String {
    let key = match reason {
        Some(PlanSkipReason::AlreadySorted) => "skip_already_sorted",
        Some(PlanSkipReason::ConflictSkipped) => "skip_conflict_skipped",
        Some(PlanSkipReason::RenameExhausted) => "skip_rename_exhausted",
        Some(PlanSkipReason::PathProtected) => "skip_path_protected",
        None => "skip_conflict_skipped",
    };
    s.text(key)
}

fn scan_skip_label(s: &Strings, reason: SkipReason) -> String {
    let key = match reason {
        SkipReason::Hidden => "skip_hidden",
        SkipReason::System => "skip_system",
        SkipReason::Symlink => "skip_symlink",
        SkipReason::ExcludedByFilter => "skip_excluded",
        SkipReason::TempWithoutPrimary => "skip_temp_without_primary",
        SkipReason::PrimarySkipped => "skip_primary_skipped",
        SkipReason::SubfoldersDisabled => "skip_subfolders_disabled",
        SkipReason::DateFolder => "skip_date_folder",
        SkipReason::Unreadable => "skip_unreadable",
    };
    s.text(key)
}

struct PlanView {
    rows: Vec<PlanRow>,
    summary: PlanSummary,
    pending: Option<(String, String)>,
    path_warning: Option<String>,
    total_rows: usize,
}

fn plan_item_row(
    item: &PlanItem,
    plan: &SortPlan,
    folder: &str,
    language: Language,
    s: &Strings,
) -> PlanRow {
    let target = item.final_target.as_deref().unwrap_or(&item.target);
    let kind = if item.kind == EntryKind::Dir {
        FileType::Folders
    } else {
        item.file_type
    }
    .folder_name(plan.folder_language)
    .to_owned();
    let (mut status, mut tone) = match item.resolution {
        Resolution::Move => (s.text("plan_move"), 0),
        Resolution::Rename => (s.text("plan_rename"), 0),
        Resolution::Overwrite => (s.text("plan_overwrite"), 2),
        Resolution::Skip => (
            format!(
                "{}: {}",
                s.get("plan_skip"),
                plan_skip_label(s, item.skip_reason)
            ),
            1,
        ),
        Resolution::Pending => (s.text("plan_conflict"), 2),
    };
    if item.path_protected && item.resolution != Resolution::Skip {
        status = format!("{status} (PATH)");
        tone = 2;
    }
    let date = match language {
        Language::Ru => item.date.format("%d.%m.%Y").to_string(),
        Language::En => item.date.format("%Y-%m-%d").to_string(),
    };
    PlanRow {
        folder: SharedString::from(folder),
        source: SharedString::from(item.name.clone()),
        target: SharedString::from(relative_path(&plan.parent, target)),
        kind: SharedString::from(kind),
        date: SharedString::from(date),
        size: SharedString::from(format_size(item.size)),
        status: SharedString::from(status),
        tone,
    }
}

fn plan_skipped_row(name: &str, reason: SkipReason, folder: &str, s: &Strings) -> PlanRow {
    PlanRow {
        folder: SharedString::from(folder),
        source: SharedString::from(name),
        target: SharedString::from("—"),
        kind: SharedString::from("—"),
        date: SharedString::from("—"),
        size: SharedString::from("—"),
        status: SharedString::from(format!(
            "{}: {}",
            s.get("plan_skip"),
            scan_skip_label(s, reason)
        )),
        tone: 1,
    }
}

fn batch_folder_error_label(s: &Strings, err: &BatchFolderError) -> (String, i32) {
    match err {
        BatchFolderError::Blocked { reason, .. } => (
            format!(
                "{}{}",
                s.get("sort_status_blocked"),
                block_reason_label(s, reason)
            ),
            3,
        ),
        BatchFolderError::Missing => (s.text("sort_status_missing"), 2),
        BatchFolderError::Failed(message) => (s.format("error_generic", &[("msg", message)]), 3),
    }
}

fn build_plan_view(plan: &SortPlan, language: Language, s: &Strings) -> PlanView {
    let summary = plan.summary();
    let total_rows = plan.items.len() + plan.skipped.len();
    let mut rows = Vec::new();

    for item in &plan.items {
        if rows.len() >= MAX_PLAN_ROWS {
            break;
        }
        rows.push(plan_item_row(item, plan, "", language, s));
    }
    for skipped in &plan.skipped {
        if rows.len() >= MAX_PLAN_ROWS {
            break;
        }
        rows.push(plan_skipped_row(&skipped.name, skipped.reason, "", s));
    }

    let pending = plan
        .items
        .iter()
        .find(|item| item.resolution == Resolution::Pending)
        .map(|item| (item.name.clone(), relative_path(&plan.parent, &item.target)));

    let path_warning = {
        let warning_items = plan.path_warning_items();
        if warning_items.is_empty() {
            None
        } else {
            let mut names: Vec<String> = Vec::new();
            for item in &warning_items {
                if !names.contains(&item.name) {
                    names.push(item.name.clone());
                }
            }
            let total = names.len();
            names.truncate(5);
            let mut list = names.join(", ");
            if total > 5 {
                list.push_str(", …");
            }
            Some(s.format("plan_path_warning", &[("names", &list)]))
        }
    };

    PlanView {
        rows,
        summary,
        pending,
        path_warning,
        total_rows,
    }
}

fn build_batch_plan_view(plan: &BatchSortPlan, language: Language, s: &Strings) -> PlanView {
    let summary = plan.summary();
    let folders: Vec<PathBuf> = plan
        .entries
        .iter()
        .map(|entry| entry.folder.clone())
        .collect();
    let labels = unique_folder_labels(&folders);
    let mut total_rows = 0usize;
    for entry in &plan.entries {
        match &entry.result {
            Ok(folder_plan) => {
                total_rows += folder_plan.items.len() + folder_plan.skipped.len();
            }
            Err(_) => total_rows += 1,
        }
    }
    let mut rows = Vec::new();
    for (index, entry) in plan.entries.iter().enumerate() {
        let folder = labels
            .get(index)
            .cloned()
            .unwrap_or_else(|| folder_label(&entry.folder));
        match &entry.result {
            Ok(folder_plan) => {
                for item in &folder_plan.items {
                    if rows.len() >= MAX_PLAN_ROWS {
                        break;
                    }
                    rows.push(plan_item_row(item, folder_plan, &folder, language, s));
                }
                for skipped in &folder_plan.skipped {
                    if rows.len() >= MAX_PLAN_ROWS {
                        break;
                    }
                    rows.push(plan_skipped_row(&skipped.name, skipped.reason, &folder, s));
                }
            }
            Err(err) => {
                if rows.len() < MAX_PLAN_ROWS {
                    let (status, tone) = batch_folder_error_label(s, err);
                    rows.push(PlanRow {
                        folder: SharedString::from(folder),
                        source: SharedString::from("—"),
                        target: SharedString::from("—"),
                        kind: SharedString::from("—"),
                        date: SharedString::from("—"),
                        size: SharedString::from("—"),
                        status: SharedString::from(status),
                        tone,
                    });
                }
            }
        }
    }

    let pending = plan
        .first_pending_conflict()
        .and_then(|(folder_index, item_index)| {
            let entry = plan.entries.get(folder_index)?;
            let folder_plan = entry.result.as_ref().ok()?;
            let item = folder_plan.items.get(item_index)?;
            let folder = labels
                .get(folder_index)
                .cloned()
                .unwrap_or_else(|| folder_label(&entry.folder));
            Some((
                format!("{folder}/{}", item.name),
                relative_path(&folder_plan.parent, &item.target),
            ))
        });

    let path_warning = {
        let warning_items = plan.path_warning_items();
        if warning_items.is_empty() {
            None
        } else {
            let mut names: Vec<String> = Vec::new();
            for (folder_index, item) in warning_items {
                let folder = labels.get(folder_index).map(String::as_str).unwrap_or("");
                let name = if folder.is_empty() {
                    item.name.clone()
                } else {
                    format!("{folder}/{}", item.name)
                };
                if !names.contains(&name) {
                    names.push(name);
                }
            }
            let total = names.len();
            names.truncate(5);
            let mut list = names.join(", ");
            if total > 5 {
                list.push_str(", …");
            }
            Some(s.format("plan_path_warning", &[("names", &list)]))
        }
    };

    PlanView {
        rows,
        summary,
        pending,
        path_warning,
        total_rows,
    }
}

fn build_batch_folder_rows(
    state: &AppState,
    folders: &[PathBuf],
    s: &Strings,
) -> Vec<BatchFolderRow> {
    folders
        .iter()
        .map(|folder| {
            let key = path_key(folder);
            let selected = state.batch_selected.contains(&key);
            let mut note = String::new();
            let mut tone = 0;
            if state.batch_mode {
                if let Some(entry) = state.batch_plan.as_ref().and_then(|plan| {
                    plan.entries
                        .iter()
                        .find(|entry| path_key(&entry.folder) == key)
                }) {
                    match &entry.result {
                        Ok(folder_plan) => {
                            let summary = folder_plan.summary();
                            note =
                                format!("{}: {}", s.get("sort_summary_to_move"), summary.to_move);
                            if summary.conflicts_total > 0 {
                                note.push_str(&format!(
                                    " · {}: {}",
                                    s.get("sort_summary_conflicts"),
                                    summary.conflicts_total
                                ));
                            }
                            tone = if summary.conflicts_pending > 0 { 2 } else { 0 };
                        }
                        Err(err) => {
                            let (text, error_tone) = batch_folder_error_label(s, err);
                            note = text;
                            tone = error_tone;
                        }
                    }
                }
            }
            BatchFolderRow {
                path: SharedString::from(folder.to_string_lossy().into_owned()),
                selected,
                note: SharedString::from(note),
                tone,
            }
        })
        .collect()
}

fn build_group_chip_rows(
    settings: &FolderSettings,
    selected: &[String],
) -> [Vec<FilterGroupChip>; 4] {
    let chips = FileType::FILTER_GROUPS.iter().map(|ty| FilterGroupChip {
        id: SharedString::from(ty.id()),
        label: SharedString::from(ty.folder_name(settings.folder_language)),
        selected: selected.iter().any(|group| group == ty.id()),
    });
    let mut rows: [Vec<FilterGroupChip>; 4] = Default::default();
    for (index, chip) in chips.enumerate() {
        rows[index / 4].push(chip);
    }
    rows
}

fn build_journal_item_rows(op: &OperationRecord, s: &Strings) -> (Vec<JournalItemRow>, usize) {
    let mut rows = Vec::new();
    let mut total = 0usize;
    for item in &op.items {
        total += 1 + item.attachments.len();
        if rows.len() < MAX_JOURNAL_ROWS {
            let (status, tone) = item_status(s, op.kind, item.state);
            let reason = item
                .error
                .as_deref()
                .map(|code| reason_label(s, code))
                .unwrap_or_default();
            rows.push(JournalItemRow {
                source: SharedString::from(relative_path(&op.parent, &item.source)),
                target: SharedString::from(relative_path(&op.parent, &item.target)),
                status: SharedString::from(status),
                reason: SharedString::from(reason),
                tone,
            });
        }
        for attachment in &item.attachments {
            if rows.len() >= MAX_JOURNAL_ROWS {
                continue;
            }
            let (status, tone) = item_status(s, op.kind, attachment.state);
            let reason = attachment
                .error
                .as_deref()
                .map(|code| reason_label(s, code))
                .unwrap_or_default();
            rows.push(JournalItemRow {
                source: SharedString::from(format!(
                    "↳ {}",
                    relative_path(&op.parent, &attachment.source)
                )),
                target: SharedString::from(relative_path(&op.parent, &attachment.target)),
                status: SharedString::from(status),
                reason: SharedString::from(reason),
                tone,
            });
        }
    }
    (rows, total)
}

fn refresh_all(app: &AppWindow, state: &AppState) {
    let s = Strings::load(state.language);
    let folders = saved_folders(&state.config);
    let folder_items: Vec<SharedString> = folders
        .iter()
        .map(|folder| SharedString::from(folder.to_string_lossy().into_owned()))
        .collect();
    app.set_folder_items(ModelRc::new(VecModel::from(folder_items)));

    let selected_index = state
        .selected
        .as_ref()
        .and_then(|selected| {
            let key = path_key(selected);
            folders.iter().position(|folder| path_key(folder) == key)
        })
        .unwrap_or(0);
    app.set_selected_folder_index(selected_index as i32);
    app.set_selected_folder_text(SharedString::from(
        state
            .selected
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default(),
    ));
    app.set_has_selection(state.selected.is_some());
    app.set_batch_mode(state.batch_mode);
    let selected_batch = selected_batch_folders(state);
    let batch_selected_count = selected_batch.len();
    let folder_total = folders.len();
    app.set_batch_folder_rows(ModelRc::new(VecModel::from(build_batch_folder_rows(
        state, &folders, &s,
    ))));
    app.set_batch_selected_text(SharedString::from(s.format(
        "sort_batch_selected",
        &[
            ("selected", &batch_selected_count.to_string()),
            ("total", &folder_total.to_string()),
        ],
    )));
    app.set_policy_items(ModelRc::new(VecModel::from(policy_labels(state.language))));

    let busy = state.job.is_some();
    app.set_busy(busy);
    app.set_folders_enabled(!busy);
    app.set_can_cancel(busy);

    let mut guard_ok = false;
    let selected_policy = state
        .selected
        .as_ref()
        .and_then(|path| state.config.folder(path))
        .map(|settings| settings.conflict_policy)
        .unwrap_or(ConflictPolicy::Ask);
    let (status_text, status_kind) = if state.batch_mode {
        if busy {
            (s.text("sort_status_busy"), 1)
        } else if let Some(batch_plan) = &state.batch_plan {
            (
                s.format(
                    "sort_batch_status_plan",
                    &[
                        ("ready", &batch_plan.ready_folders().to_string()),
                        ("total", &batch_plan.entries.len().to_string()),
                        ("failed", &batch_plan.failed_folders().to_string()),
                    ],
                ),
                if batch_plan.failed_folders() > 0
                    || batch_plan.pending_conflicts() > 0
                    || batch_plan.has_pending_path_warning()
                {
                    2
                } else {
                    1
                },
            )
        } else {
            (
                s.format(
                    "sort_batch_status",
                    &[
                        ("selected", &batch_selected_count.to_string()),
                        ("total", &folder_total.to_string()),
                    ],
                ),
                if batch_selected_count > 0 { 1 } else { 2 },
            )
        }
    } else if let Some(path) = &state.selected {
        match state.guard.check(path) {
            Err(block) => (
                format!(
                    "{}{}",
                    s.get("sort_status_blocked"),
                    block_reason_label(&s, block.reason())
                ),
                3,
            ),
            Ok(()) if !path.is_dir() => (s.text("sort_status_missing"), 2),
            Ok(()) if busy => (s.text("sort_status_busy"), 1),
            Ok(()) => {
                guard_ok = true;
                (s.text("sort_status_ready"), 1)
            }
        }
    } else {
        (String::new(), 0)
    };
    app.set_policy_index(policy_index(selected_policy));
    app.set_folder_status(SharedString::from(status_text));
    app.set_folder_status_kind(status_kind);
    let admin_warning_text = if state.batch_mode {
        if busy {
            String::new()
        } else {
            let home = user_home_dir();
            let any_outside = selected_batch.iter().any(|path| {
                state.guard.check(path).is_ok()
                    && path.is_dir()
                    && is_outside_profile(path, home.as_deref())
            });
            if any_outside {
                s.text("admin_rights_warning")
            } else {
                String::new()
            }
        }
    } else if guard_ok {
        let home = user_home_dir();
        state
            .selected
            .as_ref()
            .filter(|path| is_outside_profile(path, home.as_deref()))
            .map(|_| s.text("admin_rights_warning"))
            .unwrap_or_default()
    } else {
        String::new()
    };
    app.set_admin_warning_text(SharedString::from(admin_warning_text));

    let plan_view = if state.batch_mode {
        state
            .batch_plan
            .as_ref()
            .map(|plan| build_batch_plan_view(plan, state.language, &s))
    } else {
        state
            .plan
            .as_ref()
            .map(|plan| build_plan_view(plan, state.language, &s))
    };
    let (rows, summary, pending, path_warning, total_rows, has_plan) = match plan_view {
        Some(view) => (
            view.rows,
            view.summary,
            view.pending,
            view.path_warning,
            view.total_rows,
            true,
        ),
        None => (Vec::new(), PlanSummary::default(), None, None, 0, false),
    };
    let shown = rows.len();
    let pending_conflict = pending.is_some();
    let pending_path_warning = path_warning.is_some();
    app.set_has_path_warning(pending_path_warning);
    app.set_path_warning_text(SharedString::from(path_warning.unwrap_or_default()));
    app.set_plan_rows(ModelRc::new(VecModel::from(rows)));
    app.set_plan_note(SharedString::from(if shown < total_rows {
        format!("{}: {} / {}", s.get("sort_shown"), shown, total_rows)
    } else {
        String::new()
    }));
    let empty_plan_text = if state.batch_mode {
        if folders.is_empty() {
            s.text("sort_empty_folders")
        } else if batch_selected_count == 0 {
            s.text("sort_batch_empty_selection")
        } else if state.batch_plan.is_some() {
            s.text("sort_empty_plan")
        } else {
            s.text("sort_batch_empty_plan")
        }
    } else if state.selected.is_some() {
        s.text("sort_empty_plan")
    } else {
        s.text("sort_empty_folders")
    };
    app.set_empty_plan_text(SharedString::from(empty_plan_text));
    app.set_summary_to_move_text(SharedString::from(format!(
        "{}: {}",
        s.get("sort_summary_to_move"),
        summary.to_move
    )));
    app.set_summary_skipped_text(SharedString::from(format!(
        "{}: {}",
        s.get("sort_summary_skipped"),
        summary.skipped_scan + summary.skipped_plan
    )));
    app.set_summary_conflicts_text(SharedString::from(format!(
        "{}: {}",
        s.get("sort_summary_conflicts"),
        summary.conflicts_total
    )));
    app.set_summary_pending_text(SharedString::from(format!(
        "{}: {}",
        s.get("sort_summary_pending"),
        summary.conflicts_pending
    )));
    app.set_summary_bytes_text(SharedString::from(format!(
        "{}: {}",
        s.get("sort_summary_bytes"),
        format_size(summary.bytes)
    )));
    app.set_execute_label(SharedString::from(format!(
        "{} ({})",
        s.get("sort_execute"),
        summary.to_move
    )));
    app.set_has_pending_conflict(pending_conflict);
    if let Some((source, target)) = pending {
        app.set_conflict_source(SharedString::from(source));
        app.set_conflict_target(SharedString::from(target));
        app.set_conflict_message(SharedString::from(s.get("sort_conflict_message")));
    } else {
        app.set_conflict_source(SharedString::default());
        app.set_conflict_target(SharedString::default());
        app.set_conflict_message(SharedString::default());
        app.set_apply_to_all(false);
    }

    let analyze_label = if busy && state.job == Some(JobKind::Analyze) {
        if state.batch_mode {
            s.text("sort_batch_analyzing")
        } else {
            s.text("sort_analyzing")
        }
    } else if has_plan {
        s.text("sort_reanalyze")
    } else if state.batch_mode {
        s.format(
            "sort_batch_analyze_count",
            &[("n", &batch_selected_count.to_string())],
        )
    } else {
        s.text("sort_analyze")
    };
    app.set_analyze_label(SharedString::from(analyze_label));
    let can_analyze = if state.batch_mode {
        !busy && batch_selected_count > 0
    } else {
        !busy && guard_ok
    };
    app.set_can_analyze(can_analyze);
    let can_execute = if state.batch_mode {
        !busy
            && state.batch_plan.is_some()
            && has_plan
            && summary.conflicts_pending == 0
            && !pending_path_warning
            && summary.to_move > 0
    } else {
        !busy
            && guard_ok
            && has_plan
            && summary.conflicts_pending == 0
            && !pending_path_warning
            && summary.to_move > 0
    };
    app.set_can_execute(can_execute);

    let progress = if busy && state.progress_total > 0 {
        (state.progress_done as f32 / state.progress_total as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    app.set_progress(progress);
    let progress_text = if busy {
        if let Some(current) = &state.progress_current {
            if state.progress_total > 0 {
                format!(
                    "{} / {} · {}",
                    state.progress_done, state.progress_total, current
                )
            } else {
                current.clone()
            }
        } else if state.job == Some(JobKind::Analyze) {
            if state.batch_mode {
                s.text("sort_batch_analyzing")
            } else {
                s.text("sort_analyzing")
            }
        } else if state.job == Some(JobKind::Undo) {
            s.text("undo_running")
        } else {
            s.text("sort_executing")
        }
    } else {
        String::new()
    };
    app.set_progress_text(SharedString::from(progress_text));

    if let Some((text, kind)) = &state.result {
        app.set_result_text(SharedString::from(text.clone()));
        app.set_result_kind(*kind);
    } else {
        app.set_result_text(SharedString::default());
        app.set_result_kind(0);
    }

    // ----- Overview tab -------------------------------------------------
    app.set_overview_has_folders(!folders.is_empty());
    app.set_overview_loading(state.overview_loading);
    app.set_overview_can_refresh(state.selected.is_some());
    app.set_overview_status_text(SharedString::from(if state.overview_loading {
        s.text("overview_loading")
    } else {
        String::new()
    }));
    let overview_error = state.overview_error.clone().unwrap_or_default();
    app.set_overview_has_error(!overview_error.is_empty());
    app.set_overview_error_text(SharedString::from(overview_error));
    let overview_folder_language = state
        .selected
        .as_ref()
        .and_then(|path| state.config.folder(path))
        .map(|settings| settings.folder_language)
        .unwrap_or(FolderLanguage::Ru);
    let overview_tree = state.overview.as_ref();
    let overview_has_tree = overview_tree.is_some_and(|tree| !tree.years.is_empty());
    app.set_overview_has_tree(overview_has_tree);
    app.set_overview_is_empty(
        overview_tree.is_some() && !overview_has_tree && !state.overview_loading,
    );
    app.set_overview_stats_text(SharedString::from(
        overview_tree
            .map(|tree| {
                s.format(
                    "overview_total",
                    &[
                        ("items", &tree.item_count.to_string()),
                        ("size", &format_size(tree.total_size)),
                    ],
                )
            })
            .unwrap_or_default(),
    ));
    let overview_rows = overview_tree
        .map(|tree| {
            build_overview_tree_rows(
                tree,
                &state.overview_expanded_years,
                &state.overview_expanded_months,
                state.overview_selected_day,
            )
        })
        .unwrap_or_default();
    app.set_overview_tree_rows(ModelRc::new(VecModel::from(overview_rows)));

    let overview_day = state.overview_day.as_ref();
    let overview_crumbs: Vec<SharedString> = match (state.overview_selected_day, overview_day) {
        (Some((year, month, day)), Some(_)) => vec![
            SharedString::from(format!("{year:04}")),
            SharedString::from(format!("{month:02}")),
            SharedString::from(format!("{day:02}")),
        ],
        _ => Vec::new(),
    };
    app.set_overview_crumbs(ModelRc::new(VecModel::from(overview_crumbs)));
    app.set_overview_day_totals_text(SharedString::from(
        overview_day
            .map(|day| {
                s.format(
                    "overview_day_totals",
                    &[
                        ("items", &day.entries.len().to_string()),
                        ("size", &format_size(day.total_size)),
                    ],
                )
            })
            .unwrap_or_default(),
    ));
    app.set_overview_has_day(overview_day.is_some());
    if let Some(day) = overview_day {
        let (chips, filter_index, chips_width) = build_overview_chips(
            day,
            &s,
            overview_folder_language,
            state.overview_type_filter,
        );
        app.set_overview_type_chips(ModelRc::new(VecModel::from(chips)));
        app.set_overview_type_filter(filter_index);
        app.set_overview_chips_width(chips_width);
        let filter = state.overview_type_filter;
        let filtered: Vec<&DayEntry> = day
            .entries
            .iter()
            .filter(|entry| match filter {
                Some(ty) => entry.file_type == ty,
                None => true,
            })
            .collect();
        let total = filtered.len();
        let shown = total.min(state.overview_day_limit);
        let selected_index = state
            .overview_selected_entry
            .as_ref()
            .and_then(|selected| {
                filtered
                    .iter()
                    .take(shown)
                    .position(|entry| &entry.path == selected)
            })
            .map(|index| index as i32)
            .unwrap_or(-1);
        let day_rows: Vec<OverviewDayRow> = filtered
            .iter()
            .take(shown)
            .map(|entry| OverviewDayRow {
                name: SharedString::from(entry.name.clone()),
                kind: SharedString::from(if entry.is_dir {
                    FileType::Folders.folder_name(overview_folder_language)
                } else {
                    entry.file_type.folder_name(overview_folder_language)
                }),
                size: SharedString::from(format_size(entry.size)),
                modified: SharedString::from(format_modified(entry.modified, state.language)),
                tone: if entry.is_dir { 1 } else { 0 },
            })
            .collect();
        app.set_overview_day_rows(ModelRc::new(VecModel::from(day_rows)));
        app.set_overview_selected_index(selected_index);
        app.set_overview_has_selected(selected_index >= 0);
        app.set_overview_has_more(shown < total);
        app.set_overview_note_text(SharedString::from(if shown < total {
            format!("{}: {} / {}", s.get("sort_shown"), shown, total)
        } else {
            String::new()
        }));
        let empty_text = if day.entries.is_empty() {
            s.text("overview_day_empty")
        } else if total == 0 {
            s.text("overview_type_empty")
        } else {
            String::new()
        };
        app.set_overview_day_empty_text(SharedString::from(empty_text));
    } else {
        app.set_overview_type_chips(ModelRc::new(VecModel::from(Vec::<OverviewChip>::new())));
        app.set_overview_type_filter(0);
        app.set_overview_chips_width(0.0);
        app.set_overview_day_rows(ModelRc::new(VecModel::from(Vec::<OverviewDayRow>::new())));
        app.set_overview_selected_index(-1);
        app.set_overview_has_selected(false);
        app.set_overview_has_more(false);
        app.set_overview_note_text(SharedString::default());
        app.set_overview_day_empty_text(SharedString::default());
    }
    if let Some((text, kind)) = &state.overview_result {
        app.set_overview_result_text(SharedString::from(text.clone()));
        app.set_overview_result_kind(*kind);
    } else {
        app.set_overview_result_text(SharedString::default());
        app.set_overview_result_kind(0);
    }

    // ----- Search tab ---------------------------------------------------
    app.set_search_has_folders(!folders.is_empty());
    let (search_folder_ready, search_folder_error) = match &state.selected {
        Some(path) => match state.guard.check(path) {
            Err(block) => (
                false,
                format!(
                    "{}{}",
                    s.get("sort_status_blocked"),
                    block_reason_label(&s, block.reason())
                ),
            ),
            Ok(()) if !path.is_dir() => (false, s.text("overview_error_missing")),
            Ok(()) => (true, String::new()),
        },
        None => (false, String::new()),
    };
    let search_working = state.search_indexing || state.search_running || state.dup_running;
    let search_input_enabled =
        search_folder_ready && !search_working && !state.search_stats_loading;
    app.set_search_input_enabled(search_input_enabled);
    app.set_search_busy(search_working);
    app.set_search_mode_duplicates(state.search_duplicates_mode);
    app.set_search_can_index(search_input_enabled);
    app.set_search_can_run(search_input_enabled && !state.search_query.trim().is_empty());
    app.set_search_can_clear(
        !search_working
            && (!state.search_query.trim().is_empty()
                || !state.search_extensions_text.trim().is_empty()
                || !state.search_date_from_text.trim().is_empty()
                || !state.search_date_to_text.trim().is_empty()
                || !state.search_min_size_text.trim().is_empty()
                || !state.search_max_size_text.trim().is_empty()
                || state.search_type_index != 0
                || state.search_results.is_some()
                || state.search_has_run),
    );
    app.set_search_can_cancel(
        search_working
            && (state.search_index_cancel.is_some()
                || state.search_cancel.is_some()
                || state.dup_cancel.is_some()),
    );
    let index_empty = state
        .search_stats
        .as_ref()
        .is_some_and(|stats| stats.files == 0);
    app.set_search_index_primary(index_empty);
    app.set_search_slow_hint(
        state.search_mode != SearchMode::Name
            && (state.search_regex || state.search_case_sensitive),
    );
    app.set_search_mode_index(match state.search_mode {
        SearchMode::Name => 0,
        SearchMode::Content => 1,
        SearchMode::Both => 2,
    });
    app.set_search_match_index(match state.search_match_mode {
        MatchMode::All => 0,
        MatchMode::Any => 1,
    });
    app.set_search_regex(state.search_regex);
    app.set_search_case_sensitive(state.search_case_sensitive);

    let selected_settings = state.selected.as_ref().map(|path| {
        state
            .config
            .folder(path)
            .cloned()
            .unwrap_or_else(|| FolderSettings::new(path.as_path()))
    });
    let requested_ocr_languages = selected_settings
        .as_ref()
        .map(|settings| settings.search.ocr_languages.as_str())
        .unwrap_or("rus+eng");
    let ocr_tool_ok = ocr_tool_ready(&state.ocr_availability, requested_ocr_languages);
    let search_ocr_ready = selected_settings
        .as_ref()
        .is_some_and(|settings| folder_ocr_search_ready(state, settings));
    let (search_ocr_hint, search_ocr_hint_kind) = if !ocr_tool_ok {
        format_ocr_status(&s, &state.ocr_availability, requested_ocr_languages)
    } else if let Some(settings) = &selected_settings {
        if !settings.search.index_content {
            (s.text("settings_ocr_needs_content"), 2)
        } else if !settings.search.ocr_enabled {
            (s.text("search_ocr_disabled_folder"), 2)
        } else if !settings.search.include_ocr_in_content {
            (s.text("search_ocr_disabled_settings"), 2)
        } else {
            (s.text("search_ocr_hint_ready"), 0)
        }
    } else {
        (String::new(), 0)
    };
    app.set_search_include_ocr(search_ocr_ready && state.search_include_ocr);
    app.set_search_ocr_ready(search_ocr_ready);
    app.set_search_ocr_hint(SharedString::from(search_ocr_hint));
    app.set_search_ocr_hint_kind(search_ocr_hint_kind);

    let type_labels: Vec<SharedString> = type_filter_labels(&s, overview_folder_language)
        .into_iter()
        .map(SharedString::from)
        .collect();
    let type_index = state
        .search_type_index
        .min(type_labels.len().saturating_sub(1));
    let type_text = type_labels.get(type_index).cloned().unwrap_or_default();
    app.set_search_type_items(ModelRc::new(VecModel::from(type_labels)));
    app.set_search_type_index(type_index as i32);
    app.set_search_type_text(type_text);

    let search_index_status = if !search_folder_ready {
        String::new()
    } else if state.search_stats_loading
        || (state.search_indexing
            && !state
                .search_stats
                .as_ref()
                .is_some_and(|stats| stats.files > 0))
    {
        if state.search_indexing {
            s.text("search_indexing")
        } else {
            s.text("search_index_loading")
        }
    } else if let Some(stats) = &state.search_stats {
        format_index_status(&s, state.language, stats)
    } else {
        String::new()
    };
    app.set_search_index_status(SharedString::from(search_index_status));

    let (search_progress, search_progress_text) = if state.dup_running {
        match &state.dup_progress {
            Some(progress) if progress.phase == DuplicatePhase::Hashing && progress.total > 0 => (
                (progress.done as f32 / progress.total as f32).clamp(0.0, 1.0),
                format!(
                    "{} / {} · {}",
                    progress.done, progress.total, progress.current
                ),
            ),
            Some(progress) if progress.phase == DuplicatePhase::Scanning => (
                0.0,
                s.format(
                    "dup_scanning",
                    &[
                        ("done", &progress.done.to_string()),
                        ("current", &progress.current),
                    ],
                ),
            ),
            Some(progress) => (
                0.0,
                format!("{} · {}", s.get("dup_running"), progress.current),
            ),
            None => (0.0, s.text("dup_running")),
        }
    } else if state.search_indexing {
        match &state.search_index_progress {
            Some(progress) if progress.total > 0 => (
                (progress.done as f32 / progress.total as f32).clamp(0.0, 1.0),
                format!(
                    "{} / {} · {}",
                    progress.done, progress.total, progress.current
                ),
            ),
            Some(progress) => (
                0.0,
                format!("{} · {}", s.get("search_indexing"), progress.current),
            ),
            None => (0.0, s.text("search_indexing")),
        }
    } else if state.search_running {
        match &state.search_progress {
            Some(progress) if progress.total > 0 => (
                (progress.done as f32 / progress.total as f32).clamp(0.0, 1.0),
                format!(
                    "{} / {} · {}",
                    progress.done, progress.total, progress.current
                ),
            ),
            Some(progress) => (
                0.0,
                format!("{} · {}", s.get("search_running"), progress.current),
            ),
            None => (0.0, s.text("search_running")),
        }
    } else {
        (0.0, String::new())
    };
    app.set_search_progress(search_progress);
    app.set_search_progress_text(SharedString::from(search_progress_text));

    let search_error_text = if !search_folder_error.is_empty() {
        search_folder_error.clone()
    } else {
        state
            .search_error
            .clone()
            .or_else(|| state.search_form_error.clone())
            .unwrap_or_default()
    };
    app.set_search_error_text(SharedString::from(search_error_text));
    if let Some((text, kind)) = &state.search_result {
        app.set_search_result_text(SharedString::from(text.clone()));
        app.set_search_result_kind(*kind);
    } else {
        app.set_search_result_text(SharedString::default());
        app.set_search_result_kind(0);
    }

    let results = state.search_results.as_ref();
    let results_title = match results {
        Some(results) => s.format(
            "search_results_title",
            &[("n", &results.total_matches.to_string())],
        ),
        None if state.search_indexing => s.text("search_indexing"),
        None => s.text("search_results"),
    };
    app.set_search_results_title(SharedString::from(results_title));
    let displayed = results
        .map(|results| results.hits.len().min(state.search_display_limit))
        .unwrap_or(0);
    let total = results.map(|results| results.total_matches).unwrap_or(0);
    let rows_have_hits = results.is_some_and(|results| !results.hits.is_empty());
    let (empty_text, empty_go_sort) = if folders.is_empty() {
        (s.text("search_no_folders"), true)
    } else if !search_folder_ready {
        (s.text("search_need_folder"), false)
    } else if rows_have_hits {
        (String::new(), false)
    } else if index_empty && !state.search_indexing {
        (s.text("search_index_empty_results"), false)
    } else if search_working {
        (
            if state.search_indexing {
                s.text("search_indexing")
            } else {
                s.text("search_running")
            },
            false,
        )
    } else if state.search_has_run {
        (s.text("search_no_results"), false)
    } else {
        (s.text("search_empty_prompt"), false)
    };
    app.set_search_empty_text(SharedString::from(empty_text));
    app.set_search_empty_go_sort(empty_go_sort);

    let search_rows: Vec<SearchRow> = match results {
        Some(results) => results
            .hits
            .iter()
            .take(displayed)
            .map(|hit| {
                let (name, snippet) = hit_segments(hit, &s);
                let [name0, name1, name2, name3, name4] = name;
                let [snippet0, snippet1, snippet2, snippet3, snippet4] = snippet;
                SearchRow {
                    name0: SharedString::from(name0),
                    name1: SharedString::from(name1),
                    name2: SharedString::from(name2),
                    name3: SharedString::from(name3),
                    name4: SharedString::from(name4),
                    path: SharedString::from(format!("…/{}", hit.rel_path)),
                    kind: SharedString::from(hit.kind.folder_name(overview_folder_language)),
                    size: SharedString::from(format_size(hit.size)),
                    snippet0: SharedString::from(snippet0),
                    snippet1: SharedString::from(snippet1),
                    snippet2: SharedString::from(snippet2),
                    snippet3: SharedString::from(snippet3),
                    snippet4: SharedString::from(snippet4),
                }
            })
            .collect(),
        None => Vec::new(),
    };
    let selected_search_index = state
        .search_selected
        .as_ref()
        .and_then(|selected| {
            results.and_then(|results| {
                results
                    .hits
                    .iter()
                    .take(displayed)
                    .position(|hit| &hit.path == selected)
            })
        })
        .map(|index| index as i32)
        .unwrap_or(-1);
    app.set_search_rows(ModelRc::new(VecModel::from(search_rows)));
    app.set_search_selected_index(selected_search_index);
    app.set_search_has_selected(selected_search_index >= 0);
    app.set_search_has_more(
        !search_working && results.is_some_and(|results| displayed < results.total_matches),
    );
    let search_note = if results.is_some() && total > 0 {
        format!("{}: {} / {}", s.get("sort_shown"), displayed, total)
    } else {
        String::new()
    };
    app.set_search_note_text(SharedString::from(search_note));

    // Duplicates mode of the Search tab.
    let duplicates_can_scan = search_folder_ready && !search_working;
    let duplicates_scan_label = if state.dup_has_run {
        s.text("dup_rescan")
    } else {
        s.text("dup_scan")
    };
    app.set_duplicates_can_scan(duplicates_can_scan);
    app.set_duplicates_scan_label(SharedString::from(duplicates_scan_label));
    let duplicates_error_text = if !search_folder_error.is_empty() {
        search_folder_error.clone()
    } else {
        state.dup_error.clone().unwrap_or_default()
    };
    app.set_duplicates_error_text(SharedString::from(duplicates_error_text));
    if let Some((text, kind)) = &state.dup_result {
        app.set_duplicates_result_text(SharedString::from(text.clone()));
        app.set_duplicates_result_kind(*kind);
    } else {
        app.set_duplicates_result_text(SharedString::default());
        app.set_duplicates_result_kind(0);
    }
    let dup_report = state.dup_report.as_ref();
    let (dup_rows, dup_total) = match dup_report {
        Some(report) => build_duplicate_rows(report, &s, state.dup_display_limit),
        None => (Vec::new(), 0),
    };
    let dup_title = match dup_report {
        Some(report) if !report.groups.is_empty() => s.format(
            "dup_results_title_count",
            &[("n", &report.groups.len().to_string())],
        ),
        _ => s.text("dup_results_title"),
    };
    let dup_summary = dup_report
        .filter(|report| !report.groups.is_empty())
        .map(|report| format_duplicate_summary(&s, report))
        .unwrap_or_default();
    let dup_selected_index = dup_report
        .and_then(|report| {
            duplicate_selected_index(
                report,
                state.dup_selected.as_deref(),
                state.dup_display_limit,
            )
        })
        .map(|index| index as i32)
        .unwrap_or(-1);
    app.set_duplicates_title_text(SharedString::from(dup_title));
    app.set_duplicates_summary_text(SharedString::from(dup_summary));
    app.set_duplicates_rows(ModelRc::new(VecModel::from(dup_rows.clone())));
    app.set_duplicates_selected_index(dup_selected_index);
    app.set_duplicates_has_selected(dup_selected_index >= 0);
    let dup_has_more = !search_working && dup_rows.len() < dup_total;
    app.set_duplicates_has_more(dup_has_more);
    app.set_duplicates_can_export(
        !search_working && dup_report.is_some_and(|report| !report.groups.is_empty()),
    );
    let dup_note = if dup_total > 0 {
        format!(
            "{}: {} / {}",
            s.get("sort_shown"),
            dup_rows.len(),
            dup_total
        )
    } else {
        String::new()
    };
    app.set_duplicates_note_text(SharedString::from(dup_note));
    let (dup_empty_text, dup_empty_go_sort) = if folders.is_empty() {
        (s.text("search_no_folders"), true)
    } else if !search_folder_ready {
        (s.text("search_need_folder"), false)
    } else if !dup_rows.is_empty() {
        (String::new(), false)
    } else if state.dup_running {
        (s.text("dup_running"), false)
    } else if let Some(report) = dup_report {
        if report.cancelled && report.groups.is_empty() {
            (s.text("dup_cancelled_short"), false)
        } else if report.groups.is_empty() {
            (s.text("dup_report_none"), false)
        } else {
            (String::new(), false)
        }
    } else {
        (s.text("dup_prompt"), false)
    };
    app.set_duplicates_empty_text(SharedString::from(dup_empty_text));
    app.set_duplicates_empty_go_sort(dup_empty_go_sort);

    // ----- Settings tab -------------------------------------------------
    app.set_settings_folder_count(folders.len() as i32);
    app.set_settings_folder_index(selected_index as i32);
    app.set_settings_general(state.settings_general);
    let settings_has_folder = !state.settings_general && state.selected.is_some();
    app.set_settings_has_folder(settings_has_folder);
    if let Some(path) = state.selected.as_ref().filter(|_| settings_has_folder) {
        let settings = state
            .config
            .folder(path)
            .cloned()
            .unwrap_or_else(|| FolderSettings::new(path));
        app.set_settings_path_text(SharedString::from(path.to_string_lossy().into_owned()));
        let exists = path.is_dir();
        app.set_settings_missing(!exists);
        let (guard_text, guard_kind) = if !exists && state.guard.check(path).is_ok() {
            (s.text("sort_status_missing"), 2)
        } else {
            match state.guard.check(path) {
                Ok(()) => (s.text("settings_guard_allowed"), 1),
                Err(block) => (
                    format!(
                        "{}{}",
                        s.get("settings_guard_blocked"),
                        block_reason_label(&s, block.reason())
                    ),
                    3,
                ),
            }
        };
        app.set_settings_guard_text(SharedString::from(guard_text));
        app.set_settings_guard_kind(guard_kind);
        app.set_settings_date_index(date_index(settings.date_source));
        app.set_settings_move_subfolders(settings.move_subfolders);
        app.set_settings_index_content(settings.search.index_content);
        let ocr_usable = ocr_tool_ready(&state.ocr_availability, &settings.search.ocr_languages);
        let (mut ocr_status, mut ocr_status_kind) =
            format_ocr_status(&s, &state.ocr_availability, &settings.search.ocr_languages);
        if ocr_status_kind == 0 || ocr_usable {
            if !settings.search.index_content {
                ocr_status = s.text("settings_ocr_needs_content");
                ocr_status_kind = 2;
            } else {
                ocr_status = format!("{} {}", ocr_status, s.text("ocr_time_hint"));
            }
        }
        app.set_settings_ocr_enabled(settings.search.ocr_enabled);
        app.set_settings_include_ocr(settings.search.include_ocr_in_content);
        app.set_settings_ocr_ready(settings.search.index_content && ocr_usable);
        app.set_settings_ocr_status(SharedString::from(ocr_status));
        app.set_settings_ocr_status_kind(ocr_status_kind);
        app.set_settings_autosort_enabled(settings.autosort.enabled);
        app.set_settings_autosort_trigger_index(match settings.autosort.trigger {
            AutosortTrigger::Logon => 0,
            AutosortTrigger::Schedule => 1,
        });
        let (autosort_status, autosort_status_kind) = if let Some(err) = &state.autostart_error {
            (s.format("settings_autosort_error", &[("msg", err)]), 3)
        } else if settings.autosort.enabled {
            let mode = match settings.autosort.trigger {
                AutosortTrigger::Logon => s.text("settings_autosort_mode_logon"),
                AutosortTrigger::Schedule => s.format(
                    "settings_autosort_mode_schedule",
                    &[("schedule", &settings.autosort.schedule)],
                ),
            };
            (
                s.format("settings_autosort_status_on", &[("mode", &mode)]),
                1,
            )
        } else {
            (s.text("settings_autosort_status_off"), 0)
        };
        app.set_settings_autosort_status(SharedString::from(autosort_status));
        app.set_settings_autosort_status_kind(autosort_status_kind);
        app.set_settings_autosort_schedule_error(SharedString::from(
            state
                .settings_errors
                .autosort_schedule
                .clone()
                .unwrap_or_default(),
        ));
        app.set_settings_folder_lang_index(folder_lang_index(settings.folder_language));
        app.set_settings_lang_mismatch(state.lang_mismatch);
        let [inc0, inc1, inc2, inc3] = build_group_chip_rows(&settings, &settings.include_groups);
        app.set_include_group_row0(ModelRc::new(VecModel::from(inc0)));
        app.set_include_group_row1(ModelRc::new(VecModel::from(inc1)));
        app.set_include_group_row2(ModelRc::new(VecModel::from(inc2)));
        app.set_include_group_row3(ModelRc::new(VecModel::from(inc3)));
        let [exc0, exc1, exc2, exc3] = build_group_chip_rows(&settings, &settings.exclude_groups);
        app.set_exclude_group_row0(ModelRc::new(VecModel::from(exc0)));
        app.set_exclude_group_row1(ModelRc::new(VecModel::from(exc1)));
        app.set_exclude_group_row2(ModelRc::new(VecModel::from(exc2)));
        app.set_exclude_group_row3(ModelRc::new(VecModel::from(exc3)));
        app.set_settings_include_error(SharedString::from(
            state.settings_errors.include.clone().unwrap_or_default(),
        ));
        app.set_settings_exclude_error(SharedString::from(
            state.settings_errors.exclude.clone().unwrap_or_default(),
        ));
        app.set_settings_max_size_error(SharedString::from(
            state.settings_errors.max_size.clone().unwrap_or_default(),
        ));
        app.set_settings_max_text_error(SharedString::from(
            state.settings_errors.max_text.clone().unwrap_or_default(),
        ));
        let (status_text, status_kind) = if let Some(err) = &state.settings_save_error {
            (err.clone(), 3)
        } else if state.settings_dirty {
            (s.text("settings_saving"), 2)
        } else if state.settings_saved_note {
            (s.text("settings_saved"), 1)
        } else {
            (String::new(), 0)
        };
        app.set_settings_status_text(SharedString::from(status_text));
        app.set_settings_status_kind(status_kind);
    } else {
        app.set_settings_path_text(SharedString::default());
        app.set_settings_missing(false);
        app.set_settings_guard_text(SharedString::default());
        app.set_settings_guard_kind(0);
        app.set_settings_lang_mismatch(false);
        app.set_settings_include_error(SharedString::default());
        app.set_settings_exclude_error(SharedString::default());
        app.set_settings_max_size_error(SharedString::default());
        app.set_settings_max_text_error(SharedString::default());
        app.set_settings_ocr_enabled(false);
        app.set_settings_include_ocr(true);
        app.set_settings_ocr_ready(false);
        app.set_settings_ocr_status(SharedString::default());
        app.set_settings_ocr_status_kind(0);
        app.set_settings_autosort_enabled(false);
        app.set_settings_autosort_trigger_index(0);
        app.set_settings_autosort_status(SharedString::default());
        app.set_settings_autosort_status_kind(0);
        app.set_settings_autosort_schedule_error(SharedString::default());
        let empty = || ModelRc::new(VecModel::from(Vec::<FilterGroupChip>::new()));
        app.set_include_group_row0(empty());
        app.set_include_group_row1(empty());
        app.set_include_group_row2(empty());
        app.set_include_group_row3(empty());
        app.set_exclude_group_row0(empty());
        app.set_exclude_group_row1(empty());
        app.set_exclude_group_row2(empty());
        app.set_exclude_group_row3(empty());
        app.set_settings_status_text(SharedString::default());
        app.set_settings_status_kind(0);
    }
    app.set_settings_language_index(match state.language {
        Language::Ru => 0,
        Language::En => 1,
    });
    app.set_settings_theme_index(theme_index(state.config.ui.theme));
    app.set_settings_data_dir_text(SharedString::from(
        state.paths.root.to_string_lossy().into_owned(),
    ));
    app.set_settings_log_level_index(match state.config.advanced.log_level.as_str() {
        "error" => 0,
        "warn" => 1,
        "info" => 2,
        _ => 3,
    });
    let log_path = state
        .paths
        .logs_dir()
        .join(sorter_core::logging::LOG_FILE_NAME);
    app.set_settings_log_hint_text(SharedString::from(s.format(
        "settings_log_hint",
        &[("path", &log_path.to_string_lossy())],
    )));

    // ----- Journal tab --------------------------------------------------
    let filter_paths = journal_filter_paths(&state.operations);
    let filter_items: Vec<SharedString> = filter_paths
        .iter()
        .enumerate()
        .map(|(idx, path)| {
            if idx == 0 {
                SharedString::from(s.get("journal_all_folders"))
            } else {
                SharedString::from(
                    path.as_ref()
                        .map(|path| path.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                )
            }
        })
        .collect();
    let filter_index = match &state.journal_filter_key {
        None => 0usize,
        Some(key) => filter_paths
            .iter()
            .position(|path| path.as_ref().is_some_and(|path| simple_key(path) == *key))
            .unwrap_or(0),
    };
    let filter_text = filter_items.get(filter_index).cloned().unwrap_or_default();
    app.set_journal_filter_items(ModelRc::new(VecModel::from(filter_items)));
    app.set_journal_filter_index(filter_index as i32);
    app.set_journal_filter_text(filter_text);

    let filtered = filtered_journal_ops(state);
    let journal_rows: Vec<JournalRow> = filtered
        .iter()
        .map(|op| JournalRow {
            when: SharedString::from(format_timestamp(&op.started_at, state.language)),
            folder: SharedString::from(op.parent.to_string_lossy().into_owned()),
            status: SharedString::from(operation_title(&s, op)),
            counts: SharedString::from(operation_counts_text(&s, op)),
            tone: operation_tone(op),
        })
        .collect();
    app.set_journal_rows(ModelRc::new(VecModel::from(journal_rows)));
    let selected_pos = state
        .journal_selected_id
        .as_ref()
        .and_then(|selected| filtered.iter().position(|op| &op.id == selected));
    app.set_journal_selected_index(selected_pos.map(|pos| pos as i32).unwrap_or(-1));
    if let Some(op) = selected_pos.and_then(|pos| filtered.get(pos).copied()) {
        app.set_journal_has_detail(true);
        app.set_journal_detail_title(SharedString::from(format_timestamp(
            &op.started_at,
            state.language,
        )));
        app.set_journal_detail_folder(SharedString::from(s.format(
            "journal_folder_line",
            &[("path", &op.parent.to_string_lossy())],
        )));
        app.set_journal_detail_status(SharedString::from(operation_title(&s, op)));
        app.set_journal_detail_tone(operation_tone(op));
        app.set_journal_detail_counts(SharedString::from(operation_counts_text(&s, op)));
        let block = undo_block_reason(op);
        app.set_journal_can_undo(block.is_none());
        app.set_journal_undo_note(SharedString::from(
            block
                .map(|reason| undo_block_label(&s, reason))
                .unwrap_or_default(),
        ));
        let (item_rows, total_items) = build_journal_item_rows(op, &s);
        let shown_items = item_rows.len();
        app.set_journal_item_rows(ModelRc::new(VecModel::from(item_rows)));
        app.set_journal_items_note(SharedString::from(if shown_items < total_items {
            format!("{}: {} / {}", s.get("sort_shown"), shown_items, total_items)
        } else {
            String::new()
        }));
    } else {
        app.set_journal_has_detail(false);
        app.set_journal_detail_title(SharedString::default());
        app.set_journal_detail_folder(SharedString::default());
        app.set_journal_detail_status(SharedString::default());
        app.set_journal_detail_tone(0);
        app.set_journal_detail_counts(SharedString::default());
        app.set_journal_can_undo(false);
        app.set_journal_undo_note(SharedString::default());
        app.set_journal_item_rows(ModelRc::new(VecModel::from(Vec::<JournalItemRow>::new())));
        app.set_journal_items_note(SharedString::default());
    }
    let journal_notice =
        legacy_and_path_notice(state.language, &state.operations, &state.missing_paths)
            .map(|(text, _)| text)
            .unwrap_or_default();
    app.set_journal_notice_text(SharedString::from(journal_notice));
    let journal_result = state
        .journal_result
        .clone()
        .or_else(|| state.journal_error.clone().map(|err| (err, 3)));
    if let Some((text, kind)) = journal_result {
        app.set_journal_result_text(SharedString::from(text));
        app.set_journal_result_kind(kind);
    } else {
        app.set_journal_result_text(SharedString::default());
        app.set_journal_result_kind(0);
    }
    app.set_journal_undo_busy(state.job == Some(JobKind::Undo) && busy);
}

#[cfg(test)]
mod overview_tests {
    use super::*;
    use sorter_core::overview::{DayNode, MonthNode, YearNode};

    fn sample_tree() -> OverviewTree {
        OverviewTree {
            parent: PathBuf::from("D:/Downloads"),
            years: vec![
                YearNode {
                    year: 2026,
                    months: vec![
                        MonthNode {
                            month: 12,
                            days: vec![
                                DayNode {
                                    day: 21,
                                    path: PathBuf::from("D:/Downloads/2026/12/21"),
                                    item_count: 7,
                                    total_size: 1024,
                                },
                                DayNode {
                                    day: 5,
                                    path: PathBuf::from("D:/Downloads/2026/12/05"),
                                    item_count: 1,
                                    total_size: 100,
                                },
                            ],
                            item_count: 8,
                            total_size: 1124,
                        },
                        MonthNode {
                            month: 11,
                            days: vec![DayNode {
                                day: 30,
                                path: PathBuf::from("D:/Downloads/2026/11/30"),
                                item_count: 2,
                                total_size: 200,
                            }],
                            item_count: 2,
                            total_size: 200,
                        },
                    ],
                    item_count: 10,
                    total_size: 1324,
                },
                YearNode {
                    year: 2025,
                    months: vec![MonthNode {
                        month: 1,
                        days: vec![DayNode {
                            day: 5,
                            path: PathBuf::from("D:/Downloads/2025/01/05"),
                            item_count: 1,
                            total_size: 50,
                        }],
                        item_count: 1,
                        total_size: 50,
                    }],
                    item_count: 1,
                    total_size: 50,
                },
            ],
            item_count: 11,
            total_size: 1374,
        }
    }

    #[test]
    fn flatten_respects_expansion_state() {
        let tree = sample_tree();
        let mut years = BTreeSet::new();
        let mut months = BTreeSet::new();
        assert_eq!(
            flatten_overview(&tree, &years, &months),
            vec![OverviewNodeRef::Year(2026), OverviewNodeRef::Year(2025)]
        );

        years.insert(2026);
        assert_eq!(
            flatten_overview(&tree, &years, &months),
            vec![
                OverviewNodeRef::Year(2026),
                OverviewNodeRef::Month(2026, 12),
                OverviewNodeRef::Month(2026, 11),
                OverviewNodeRef::Year(2025)
            ]
        );

        months.insert((2026, 12));
        years.insert(2025);
        months.insert((2025, 1));
        assert_eq!(
            flatten_overview(&tree, &years, &months),
            vec![
                OverviewNodeRef::Year(2026),
                OverviewNodeRef::Month(2026, 12),
                OverviewNodeRef::Day(2026, 12, 21),
                OverviewNodeRef::Day(2026, 12, 5),
                OverviewNodeRef::Month(2026, 11),
                OverviewNodeRef::Year(2025),
                OverviewNodeRef::Month(2025, 1),
                OverviewNodeRef::Day(2025, 1, 5),
            ]
        );
    }

    #[test]
    fn tree_rows_match_flattened_nodes_and_mark_selection() {
        let tree = sample_tree();
        let years: BTreeSet<u32> = [2026, 2025].into_iter().collect();
        let months: BTreeSet<(u32, u32)> = [(2026, 12), (2025, 1)].into_iter().collect();
        let rows = build_overview_tree_rows(&tree, &years, &months, Some((2026, 12, 5)));
        let labels: Vec<&str> = rows.iter().map(|row| row.label.as_str()).collect();
        assert_eq!(
            labels,
            vec!["2026", "12", "21", "05", "11", "2025", "01", "05"]
        );
        let kinds: Vec<i32> = rows.iter().map(|row| row.kind).collect();
        assert_eq!(kinds, vec![0, 1, 2, 2, 1, 0, 1, 2]);
        let depths: Vec<i32> = rows.iter().map(|row| row.depth).collect();
        assert_eq!(depths, vec![0, 1, 2, 2, 1, 0, 1, 2]);

        assert_eq!(rows[0].count.as_str(), "(10)");
        assert_eq!(rows[0].size.as_str(), "1.3 KB");
        assert!(rows[0].expanded);
        assert_eq!(rows[1].count.as_str(), "(8)");
        assert_eq!(rows[1].size.as_str(), "1.1 KB");
        assert!(rows[1].expanded);
        assert_eq!(rows[2].size.as_str(), "1.0 KB");
        assert!(!rows[2].selected);
        assert!(rows[3].selected, "selected day must be highlighted");
        assert!(!rows[4].expanded);
        assert_eq!(rows[5].count.as_str(), "(1)");
        assert_eq!(rows[5].size.as_str(), "50 B");

        let collapsed = build_overview_tree_rows(&tree, &BTreeSet::new(), &BTreeSet::new(), None);
        assert_eq!(collapsed.len(), 2);
        assert!(collapsed.iter().all(|row| !row.expanded && !row.selected));
    }

    #[test]
    fn chips_use_counts_filter_order_and_folder_language() {
        let day = DayContents {
            path: PathBuf::from("D:/Downloads/2026/12/21"),
            entries: vec![
                DayEntry {
                    name: "a.jpg".to_owned(),
                    path: PathBuf::from("a.jpg"),
                    file_type: FileType::Photo,
                    is_dir: false,
                    size: 10,
                    modified: None,
                },
                DayEntry {
                    name: "b.png".to_owned(),
                    path: PathBuf::from("b.png"),
                    file_type: FileType::Photo,
                    is_dir: false,
                    size: 20,
                    modified: None,
                },
                DayEntry {
                    name: "note.txt".to_owned(),
                    path: PathBuf::from("note.txt"),
                    file_type: FileType::Documents,
                    is_dir: false,
                    size: 5,
                    modified: None,
                },
                DayEntry {
                    name: "Project".to_owned(),
                    path: PathBuf::from("Project"),
                    file_type: FileType::Folders,
                    is_dir: true,
                    size: 0,
                    modified: None,
                },
            ],
            total_size: 35,
        };
        let ru = Strings::load(Language::Ru);
        let (chips, filter_index, total_width) =
            build_overview_chips(&day, &ru, FolderLanguage::Ru, Some(FileType::Documents));
        let labels: Vec<&str> = chips.iter().map(|chip| chip.label.as_str()).collect();
        assert_eq!(
            labels,
            vec![
                "Все (4)",
                "Фото (2)",
                "Текстовые документы (1)",
                "Папки (1)"
            ]
        );
        assert_eq!(filter_index, 2);
        let widths: Vec<i32> = chips.iter().map(|chip| chip.width).collect();
        assert_eq!(
            widths,
            vec![
                chip_width("Все (4)"),
                chip_width("Фото (2)"),
                chip_width("Текстовые документы (1)"),
                chip_width("Папки (1)")
            ]
        );
        let expected_width: f32 = 4.0
            + widths.iter().map(|width| *width as f32).sum::<f32>()
            + 6.0 * (chips.len() as f32 - 1.0);
        assert!((total_width - expected_width).abs() < 0.01);

        // Selecting "all" and falling back to index 0 when the type is absent.
        let (_, all_index, _) = build_overview_chips(&day, &ru, FolderLanguage::Ru, None);
        assert_eq!(all_index, 0);
        let (_, missing_index, _) =
            build_overview_chips(&day, &ru, FolderLanguage::Ru, Some(FileType::Video));
        assert_eq!(missing_index, 0);
    }
}

#[cfg(test)]
mod search_tests {
    use super::*;

    #[test]
    fn search_core_errors_are_mapped_to_friendly_messages() {
        let ru = Strings::load(Language::Ru);
        let en = Strings::load(Language::En);

        let regex = CoreError::InvalidInput("invalid regex: missing )".to_owned());
        let ru_text = format_search_core_error(&ru, &regex);
        assert!(ru_text.contains("регулярное выражение"), "{ru_text}");
        assert!(ru_text.contains("missing )"), "{ru_text}");
        assert!(!ru_text.contains("invalid regex:"), "{ru_text}");

        let en_text = format_search_core_error(&en, &regex);
        assert!(en_text.contains("Invalid regular expression"), "{en_text}");

        let invalid = CoreError::InvalidInput("bad filter".to_owned());
        assert!(format_search_core_error(&ru, &invalid).contains("bad filter"));
        let failed = CoreError::Search("database is locked".to_owned());
        assert!(format_search_core_error(&en, &failed).contains("Search error"));
        assert!(format_search_core_error(&en, &failed).contains("database is locked"));
    }
}

#[cfg(test)]
mod theme_tests {
    use super::*;

    #[test]
    fn theme_index_round_trips_all_choices() {
        for theme in [Theme::System, Theme::Light, Theme::Dark] {
            assert_eq!(theme_from_index(theme_index(theme)), theme);
        }
        assert_eq!(theme_from_index(-1), Theme::System);
    }

    #[test]
    fn resolve_dark_honours_explicit_theme_and_system_scheme() {
        assert!(!resolve_dark(Theme::Light, true));
        assert!(resolve_dark(Theme::Dark, false));
        assert!(resolve_dark(Theme::System, true));
        assert!(!resolve_dark(Theme::System, false));
    }
}

#[cfg(test)]
mod batch_tests {
    use super::*;
    use sorter_core::batch::BatchFolderExecution;

    #[test]
    fn folder_labels_disambiguate_duplicates() {
        let folders = vec![
            PathBuf::from("D:/Work/Downloads"),
            PathBuf::from("D:/Home/Documents"),
            PathBuf::from("D:/Other/Downloads"),
        ];
        let labels = unique_folder_labels(&folders);
        assert_eq!(labels[0], "D:/Work/Downloads");
        assert_eq!(labels[1], "Documents");
        assert_eq!(labels[2], "D:/Other/Downloads");
        assert_eq!(folder_label(Path::new("D:/Downloads")), "Downloads");
    }

    #[test]
    fn batch_result_distinguishes_failure_and_cancellation() {
        let failed = BatchExecutionReport {
            folders: vec![BatchFolderExecution {
                folder: PathBuf::from("D:/Downloads"),
                outcome: BatchExecutionOutcome::PlanFailed(BatchFolderError::Missing),
            }],
            cancelled: false,
        };
        let (text, kind) = format_batch_result(Language::En, &failed);
        assert_eq!(kind, 3);
        assert!(text.contains("1 folders"), "{text}");
        assert!(text.contains("errors 1"), "{text}");

        let cancelled = BatchExecutionReport {
            folders: vec![BatchFolderExecution {
                folder: PathBuf::from("D:/Downloads"),
                outcome: BatchExecutionOutcome::Cancelled,
            }],
            cancelled: true,
        };
        let (text, kind) = format_batch_result(Language::En, &cancelled);
        assert_eq!(kind, 2);
        assert!(text.contains("cancelled"), "{text}");
    }
}
