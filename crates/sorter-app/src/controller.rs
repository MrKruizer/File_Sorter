use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

use slint::{ComponentHandle, ModelRc, SharedString, Timer, TimerMode, VecModel, Weak};
use sorter_core::classify::FileType;
use sorter_core::config::{
    load_config, save_config, AppConfig, ConfigNotice, ConflictPolicy, FolderSettings, UiLanguage,
};
use sorter_core::error::CoreError;
use sorter_core::execute::{execute_plan, ExecProgress};
use sorter_core::journal::{ItemState, Journal, OperationRecord, OperationStatus};
use sorter_core::path_guard::PathGuard;
use sorter_core::paths::{normalize_path, path_key, DataPaths};
use sorter_core::plan::{
    build_plan, ConflictChoice, PlanSkipReason, PlanSummary, Resolution, SortPlan,
};
use sorter_core::scan::{EntryKind, SkipReason};

use crate::i18n::{apply_language, policy_labels, Language, Strings};
use crate::{AppWindow, PlanRow};

const MAX_PLAN_ROWS: usize = 300;

#[derive(Clone, Copy, PartialEq, Eq)]
enum JobKind {
    Analyze,
    Execute,
}

enum WorkerEvent {
    PlanDone(Result<SortPlan, CoreError>),
    Progress(ExecProgress),
    ExecuteDone(Result<OperationRecord, CoreError>),
}

struct AppState {
    paths: DataPaths,
    guard: PathGuard,
    config: AppConfig,
    language: Language,
    selected: Option<PathBuf>,
    plan: Option<Arc<SortPlan>>,
    job: Option<JobKind>,
    cancel: Option<Arc<AtomicBool>>,
    tx: Sender<WorkerEvent>,
    rx: Receiver<WorkerEvent>,
    progress_done: usize,
    progress_total: usize,
    progress_current: Option<String>,
    result: Option<(String, i32)>,
}

pub struct Controller {
    state: Rc<RefCell<AppState>>,
    timer: Rc<Timer>,
}

impl Controller {
    pub fn new() -> Self {
        let paths = DataPaths::resolve(false);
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
        Self {
            state: Rc::new(RefCell::new(AppState {
                paths,
                guard,
                config,
                language,
                selected,
                plan: None,
                job: None,
                cancel: None,
                tx,
                rx,
                progress_done: 0,
                progress_total: 0,
                progress_current: None,
                result,
            })),
            timer: Rc::new(Timer::default()),
        }
    }

    pub fn bind(self: &Rc<Self>, app: &AppWindow) {
        {
            let state = self.state.borrow();
            apply_language(app, state.language);
        }
        self.refresh(app);

        let weak = app.as_weak();
        app.on_tab_selected(move |index| {
            if let Some(app) = weak.upgrade() {
                app.set_active_tab(index);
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
    }

    fn refresh(&self, app: &AppWindow) {
        refresh_all(app, &self.state.borrow());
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

    fn select_folder(&self, app: &AppWindow, index: usize) {
        {
            let mut state = self.state.borrow_mut();
            let folders = saved_folders(&state.config);
            let Some(path) = folders.get(index).cloned() else {
                return;
            };
            if state
                .selected
                .as_ref()
                .is_some_and(|current| path_key(current) == path_key(&path))
            {
                return;
            }
            state.selected = Some(path.clone());
            state.plan = None;
            state.result = None;
            state.progress_done = 0;
            state.progress_total = 0;
            state.progress_current = None;
            state.config.ui.last_folder = Some(path);
            persist(&mut state);
        }
        self.refresh(app);
    }

    fn add_folder(&self, app: &AppWindow, path_text: &str) {
        {
            let mut state = self.state.borrow_mut();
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
                    state.plan = None;
                    state.result = None;
                    state.progress_done = 0;
                    state.progress_total = 0;
                    state.progress_current = None;
                    state.config.ui.last_folder = Some(path);
                    app.set_new_folder_path(SharedString::default());
                    persist(&mut state);
                }
            }
        }
        self.refresh(app);
    }

    fn select_policy(&self, app: &AppWindow, index: i32) {
        {
            let mut state = self.state.borrow_mut();
            let Some(path) = state.selected.clone() else {
                return;
            };
            let policy = policy_from_index(index);
            let s = Strings::load(state.language);
            let changed = {
                let settings = state.config.ensure_folder(&path);
                if settings.conflict_policy != policy {
                    settings.conflict_policy = policy;
                    true
                } else {
                    false
                }
            };
            if changed {
                if state.plan.is_some() {
                    state.plan = None;
                    state.result = Some((s.text("sort_policy_changed"), 2));
                    state.progress_done = 0;
                    state.progress_total = 0;
                    state.progress_current = None;
                }
                persist(&mut state);
            }
        }
        self.refresh(app);
    }

    fn analyze(&self, app: &AppWindow) {
        let spawned = {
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
            let s = Strings::load(state.language);
            if let Err(block) = state.guard.check(&path, settings.allow_program_files) {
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
            let tx = state.tx.clone();
            let guard = state.guard.clone();
            state.job = Some(JobKind::Analyze);
            state.cancel = Some(Arc::new(AtomicBool::new(false)));
            state.plan = None;
            state.result = None;
            state.progress_done = 0;
            state.progress_total = 0;
            state.progress_current = None;
            std::thread::spawn(move || {
                let result = build_plan(&path, &settings, &guard);
                let _ = tx.send(WorkerEvent::PlanDone(result));
            });
            true
        };
        if spawned {
            self.start_timer(app);
            self.refresh(app);
        }
    }

    fn execute(&self, app: &AppWindow) {
        let spawned = {
            let mut state = self.state.borrow_mut();
            if state.job.is_some() {
                return;
            }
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
            let tx = state.tx.clone();
            let paths = state.paths.clone();
            let cancel = Arc::new(AtomicBool::new(false));
            state.job = Some(JobKind::Execute);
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
            let choice = match choice {
                0 => ConflictChoice::Rename,
                1 => ConflictChoice::Skip,
                _ => ConflictChoice::Overwrite,
            };
            match updated.resolve_conflict(index, choice, apply_to_all) {
                Ok(()) => {
                    state.plan = Some(Arc::new(updated));
                    state.result = None;
                }
                Err(err) => {
                    state.plan = Some(Arc::new(updated));
                    state.result = Some((format_error(state.language, &err), 3));
                }
            }
        }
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
                    st.job.is_none()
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

fn persist(state: &mut AppState) {
    if let Err(err) = save_config(&state.paths.config_file(), &state.config) {
        state.result = Some((format_error(state.language, &err), 3));
    }
}

fn saved_folders(config: &AppConfig) -> Vec<PathBuf> {
    config
        .folders
        .values()
        .filter(|folder| !folder.path.as_os_str().is_empty())
        .map(|folder| folder.path.clone())
        .collect()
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

fn apply_events(state: &mut AppState, events: Vec<WorkerEvent>) {
    for event in events {
        match event {
            WorkerEvent::PlanDone(Ok(plan)) => {
                state.plan = Some(Arc::new(plan));
                state.job = None;
                state.cancel = None;
                state.progress_done = 0;
                state.progress_total = 0;
                state.progress_current = None;
                state.result = None;
            }
            WorkerEvent::PlanDone(Err(err)) => {
                state.plan = None;
                state.job = None;
                state.cancel = None;
                state.progress_done = 0;
                state.progress_total = 0;
                state.progress_current = None;
                state.result = Some((format_error(state.language, &err), 3));
            }
            WorkerEvent::Progress(progress) => {
                state.progress_done = progress.done;
                state.progress_total = progress.total;
                state.progress_current = progress.current;
            }
            WorkerEvent::ExecuteDone(Ok(operation)) => {
                state.plan = None;
                state.job = None;
                state.cancel = None;
                state.progress_done = 0;
                state.progress_total = 0;
                state.progress_current = None;
                state.result = Some(format_operation_result(state.language, &operation));
            }
            WorkerEvent::ExecuteDone(Err(err)) => {
                state.job = None;
                state.cancel = None;
                state.progress_done = 0;
                state.progress_total = 0;
                state.progress_current = None;
                state.result = Some((format_error(state.language, &err), 3));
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

fn format_size(bytes: u64) -> String {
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
    total_rows: usize,
}

fn build_plan_view(plan: &SortPlan, language: Language, s: &Strings) -> PlanView {
    let summary = plan.summary();
    let total_rows = plan.items.len() + plan.skipped.len();
    let mut rows = Vec::new();

    for item in &plan.items {
        if rows.len() >= MAX_PLAN_ROWS {
            break;
        }
        let target = item.final_target.as_deref().unwrap_or(&item.target);
        let kind = if item.kind == EntryKind::Dir {
            FileType::Folders
        } else {
            item.file_type
        }
        .folder_name(plan.folder_language)
        .to_owned();
        let (status, tone) = match item.resolution {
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
        let date = match language {
            Language::Ru => item.date.format("%d.%m.%Y").to_string(),
            Language::En => item.date.format("%Y-%m-%d").to_string(),
        };
        rows.push(PlanRow {
            source: SharedString::from(item.name.clone()),
            target: SharedString::from(relative_path(&plan.parent, target)),
            kind: SharedString::from(kind),
            date: SharedString::from(date),
            size: SharedString::from(format_size(item.size)),
            status: SharedString::from(status),
            tone,
        });
    }

    for skipped in &plan.skipped {
        if rows.len() >= MAX_PLAN_ROWS {
            break;
        }
        rows.push(PlanRow {
            source: SharedString::from(skipped.name.clone()),
            target: SharedString::from("—"),
            kind: SharedString::from("—"),
            date: SharedString::from("—"),
            size: SharedString::from("—"),
            status: SharedString::from(format!(
                "{}: {}",
                s.get("plan_skip"),
                scan_skip_label(s, skipped.reason)
            )),
            tone: 1,
        });
    }

    let pending = plan
        .items
        .iter()
        .find(|item| item.resolution == Resolution::Pending)
        .map(|item| (item.name.clone(), relative_path(&plan.parent, &item.target)));

    PlanView {
        rows,
        summary,
        pending,
        total_rows,
    }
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
    app.set_policy_items(ModelRc::new(VecModel::from(policy_labels(state.language))));

    let busy = state.job.is_some();
    app.set_busy(busy);
    app.set_folders_enabled(!busy);
    app.set_can_cancel(busy);

    let mut guard_ok = false;
    let mut selected_policy = ConflictPolicy::Ask;
    let (status_text, status_kind) = if let Some(path) = &state.selected {
        let settings = state
            .config
            .folder(path)
            .cloned()
            .unwrap_or_else(|| FolderSettings::new(path));
        selected_policy = settings.conflict_policy;
        match state.guard.check(path, settings.allow_program_files) {
            Err(block) => (
                format!(
                    "{}{}",
                    s.get("sort_status_blocked"),
                    block_reason_label(&s, block.reason())
                ),
                2,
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

    let plan_view = state
        .plan
        .as_ref()
        .map(|plan| build_plan_view(plan, state.language, &s));
    let (rows, summary, pending, total_rows, has_plan) = match plan_view {
        Some(view) => (view.rows, view.summary, view.pending, view.total_rows, true),
        None => (Vec::new(), PlanSummary::default(), None, 0, false),
    };
    let shown = rows.len();
    let pending_conflict = pending.is_some();
    app.set_plan_rows(ModelRc::new(VecModel::from(rows)));
    app.set_plan_note(SharedString::from(if shown < total_rows {
        format!("{}: {} / {}", s.get("sort_shown"), shown, total_rows)
    } else {
        String::new()
    }));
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
        s.text("sort_analyzing")
    } else if has_plan {
        s.text("sort_reanalyze")
    } else {
        s.text("sort_analyze")
    };
    app.set_analyze_label(SharedString::from(analyze_label));
    app.set_can_analyze(!busy && guard_ok);
    app.set_can_execute(
        !busy && guard_ok && has_plan && summary.conflicts_pending == 0 && summary.to_move > 0,
    );

    let progress = if busy && state.progress_total > 0 {
        (state.progress_done as f32 / state.progress_total as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    app.set_progress(progress);
    let progress_text = if busy {
        if let Some(current) = &state.progress_current {
            format!(
                "{} / {} · {}",
                state.progress_done, state.progress_total, current
            )
        } else if state.job == Some(JobKind::Analyze) {
            s.text("sort_analyzing")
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
}
