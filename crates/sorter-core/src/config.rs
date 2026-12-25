use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use chrono::Local;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::classify::FileType;
use crate::error::CoreError;
use crate::fsutil::{atomic_write, backup_path};
use crate::paths::{is_case_insensitive_fs, normalize_path, path_key};

/// Version 2 added `include_groups` / `exclude_groups` filters.
pub const CURRENT_CONFIG_VERSION: u32 = 2;

/// IDs of all file-type filter groups in canonical order.
pub fn all_filter_group_ids() -> Vec<String> {
    FileType::FILTER_GROUPS
        .iter()
        .map(|ty| ty.id().to_owned())
        .collect()
}

/// Canonicalizes one manual filter pattern: `.txt` (leading-dot extension
/// without wildcards) becomes `*.txt`.
pub fn normalize_glob_pattern(pattern: &str) -> String {
    let trimmed = pattern.trim();
    if trimmed.starts_with('.') && !trimmed.contains('*') && !trimmed.contains('?') {
        format!("*{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

/// Trims, canonicalizes and deduplicates manual filter patterns.
///
/// Deduplication follows the file system case sensitivity (case-insensitive on
/// Windows), so `*.txt` and `.TXT` are stored once.
pub fn normalize_glob_list<I, S>(patterns: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let case_insensitive = is_case_insensitive_fs();
    let mut result: Vec<String> = Vec::new();
    for pattern in patterns {
        let canonical = normalize_glob_pattern(pattern.as_ref());
        if canonical.is_empty() {
            continue;
        }
        let duplicate = result.iter().any(|existing| {
            if case_insensitive {
                existing.to_lowercase() == canonical.to_lowercase()
            } else {
                existing == &canonical
            }
        });
        if !duplicate {
            result.push(canonical);
        }
    }
    result
}

fn canonical_group_id(group: &str) -> Option<&'static str> {
    let trimmed = group.trim();
    FileType::FILTER_GROUPS
        .iter()
        .find(|ty| ty.id().eq_ignore_ascii_case(trimmed))
        .map(|ty| ty.id())
}

/// Keeps only known file-type filter groups, removes duplicates and orders
/// them canonically (`FileType::FILTER_GROUPS`).
pub fn normalize_group_list(groups: &[String]) -> Vec<String> {
    let selected: Vec<&'static str> = groups
        .iter()
        .filter_map(|group| canonical_group_id(group))
        .collect();
    FileType::FILTER_GROUPS
        .iter()
        .map(|ty| ty.id())
        .filter(|id| selected.contains(id))
        .map(str::to_owned)
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DateSource {
    #[default]
    Modified,
    Created,
    Accessed,
    Exif,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ConflictPolicy {
    Rename,
    Skip,
    Overwrite,
    #[default]
    Ask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FolderLanguage {
    #[default]
    Ru,
    En,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UiLanguage {
    #[default]
    Ru,
    En,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AutosortTrigger {
    #[default]
    Logon,
    Schedule,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowSettings {
    pub width: u32,
    pub height: u32,
    pub maximized: bool,
}

impl Default for WindowSettings {
    fn default() -> Self {
        Self {
            width: 1200,
            height: 760,
            maximized: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiSettings {
    pub language: UiLanguage,
    pub theme: Theme,
    pub software_renderer: bool,
    pub window: WindowSettings,
    pub last_folder: Option<PathBuf>,
    pub last_tab: String,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            language: UiLanguage::Ru,
            theme: Theme::System,
            software_renderer: false,
            window: WindowSettings::default(),
            last_folder: None,
            last_tab: "sort".to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchSettings {
    pub index_content: bool,
    pub ocr_enabled: bool,
    pub ocr_languages: String,
    pub max_file_size_mb: u32,
    pub max_text_kb: u32,
    pub include_ocr_in_content: bool,
}

impl Default for SearchSettings {
    fn default() -> Self {
        Self {
            index_content: true,
            ocr_enabled: false,
            ocr_languages: "rus+eng".to_owned(),
            max_file_size_mb: 20,
            max_text_kb: 256,
            include_ocr_in_content: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutosortSettings {
    pub enabled: bool,
    pub trigger: AutosortTrigger,
    pub schedule: String,
}

impl Default for AutosortSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            trigger: AutosortTrigger::Logon,
            schedule: "daily@03:00".to_owned(),
        }
    }
}

/// Per-parent-folder settings. Stored under a canonical path key in `AppConfig::folders`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FolderSettings {
    pub path: PathBuf,
    pub date_source: DateSource,
    pub conflict_policy: ConflictPolicy,
    pub folder_language: FolderLanguage,
    pub include_hidden: bool,
    pub include_system: bool,
    pub include_globs: Vec<String>,
    pub exclude_globs: Vec<String>,
    /// Selected file-type groups for the include filter (`FileType::FILTER_GROUPS` ids).
    pub include_groups: Vec<String>,
    /// Selected file-type groups for the exclude filter (`FileType::FILTER_GROUPS` ids).
    pub exclude_groups: Vec<String>,
    pub move_subfolders: bool,
    pub type_overrides: BTreeMap<String, String>,
    pub search: SearchSettings,
    pub autosort: AutosortSettings,
}

impl Default for FolderSettings {
    fn default() -> Self {
        Self {
            path: PathBuf::new(),
            date_source: DateSource::Modified,
            conflict_policy: ConflictPolicy::Ask,
            folder_language: FolderLanguage::Ru,
            include_hidden: false,
            include_system: false,
            include_globs: Vec::new(),
            exclude_globs: Vec::new(),
            include_groups: all_filter_group_ids(),
            exclude_groups: Vec::new(),
            move_subfolders: true,
            type_overrides: BTreeMap::new(),
            search: SearchSettings::default(),
            autosort: AutosortSettings::default(),
        }
    }
}

impl FolderSettings {
    pub fn new(path: &Path) -> Self {
        Self {
            path: normalize_path(path),
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IndexSettings {
    pub rebuild_on_version_change: bool,
}

impl Default for IndexSettings {
    fn default() -> Self {
        Self {
            rebuild_on_version_change: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AdvancedSettings {
    pub log_level: String,
    pub keep_backups_days: u32,
}

impl Default for AdvancedSettings {
    fn default() -> Self {
        Self {
            log_level: "info".to_owned(),
            keep_backups_days: 30,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub version: u32,
    pub ui: UiSettings,
    pub folders: BTreeMap<String, FolderSettings>,
    pub indexes: IndexSettings,
    pub advanced: AdvancedSettings,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            version: CURRENT_CONFIG_VERSION,
            ui: UiSettings::default(),
            folders: BTreeMap::new(),
            indexes: IndexSettings::default(),
            advanced: AdvancedSettings::default(),
        }
    }
}

impl AppConfig {
    pub fn folder_key(path: &Path) -> String {
        path_key(path)
    }

    pub fn folder(&self, path: &Path) -> Option<&FolderSettings> {
        self.folders.get(&Self::folder_key(path))
    }

    pub fn folder_mut(&mut self, path: &Path) -> Option<&mut FolderSettings> {
        self.folders.get_mut(&Self::folder_key(path))
    }

    /// Returns settings for `path`, creating defaults and canonicalizing the path when absent.
    pub fn ensure_folder(&mut self, path: &Path) -> &mut FolderSettings {
        let normalized = normalize_path(path);
        let key = path_key(&normalized);
        let entry = self
            .folders
            .entry(key)
            .or_insert_with(|| FolderSettings::new(&normalized));
        entry.path = normalized;
        entry
    }

    pub fn remove_folder(&mut self, path: &Path) -> bool {
        self.folders.remove(&Self::folder_key(path)).is_some()
    }

    /// Fills in derived fields after deserialization (path from key, normalized
    /// override keys, filter groups/globs) and migrates older config versions.
    pub fn normalize(&mut self) {
        if self.version < CURRENT_CONFIG_VERSION {
            if self.version <= 1 {
                // v1 had only manual globs. An empty include_globs meant "no
                // include filter", which is equivalent to all groups selected;
                // a non-empty include_globs keeps its strict manual restriction.
                for folder in self.folders.values_mut() {
                    folder.include_groups = if folder.include_globs.is_empty() {
                        all_filter_group_ids()
                    } else {
                        Vec::new()
                    };
                    folder.exclude_groups = Vec::new();
                }
            }
            self.version = CURRENT_CONFIG_VERSION;
        }
        for (key, folder) in &mut self.folders {
            if folder.path.as_os_str().is_empty() {
                folder.path = PathBuf::from(key);
            }
            folder.include_globs = normalize_glob_list(&folder.include_globs);
            folder.exclude_globs = normalize_glob_list(&folder.exclude_globs);
            folder.include_groups = normalize_group_list(&folder.include_groups);
            folder.exclude_groups = normalize_group_list(&folder.exclude_groups);
            let normalized: BTreeMap<String, String> = folder
                .type_overrides
                .iter()
                .filter_map(|(ext, ty)| {
                    let ext = ext.trim().trim_start_matches('.').to_lowercase();
                    let ty = ty.trim().to_lowercase();
                    if ext.is_empty() || ty.is_empty() {
                        None
                    } else {
                        Some((ext, ty))
                    }
                })
                .collect();
            folder.type_overrides = normalized;
        }
    }

    pub fn validate(&self) -> Result<(), CoreError> {
        if self.version != CURRENT_CONFIG_VERSION {
            return Err(CoreError::Config(format!(
                "unsupported config version {} (expected {})",
                self.version, CURRENT_CONFIG_VERSION
            )));
        }
        if !(800..=10_000).contains(&self.ui.window.width)
            || !(600..=10_000).contains(&self.ui.window.height)
        {
            return Err(CoreError::Config(format!(
                "window size {}x{} is out of range (800..10000 x 600..10000)",
                self.ui.window.width, self.ui.window.height
            )));
        }
        if self.ui.last_tab.len() > 32 {
            return Err(CoreError::Config("ui.last_tab is too long".to_owned()));
        }
        if !matches!(
            self.advanced.log_level.as_str(),
            "error" | "warn" | "info" | "debug"
        ) {
            return Err(CoreError::Config(format!(
                "invalid log level: {}",
                self.advanced.log_level
            )));
        }
        if !(1..=3650).contains(&self.advanced.keep_backups_days) {
            return Err(CoreError::Config(
                "advanced.keep_backups_days must be in 1..=3650".to_owned(),
            ));
        }
        for (key, folder) in &self.folders {
            if key.trim().is_empty() {
                return Err(CoreError::Config("empty folder key".to_owned()));
            }
            if !(1..=512).contains(&folder.search.max_file_size_mb) {
                return Err(CoreError::Config(format!(
                    "folder {key}: search.max_file_size_mb must be in 1..=512"
                )));
            }
            if !(16..=4096).contains(&folder.search.max_text_kb) {
                return Err(CoreError::Config(format!(
                    "folder {key}: search.max_text_kb must be in 16..=4096"
                )));
            }
            if folder.search.ocr_languages.trim().is_empty()
                || folder.search.ocr_languages.len() > 64
            {
                return Err(CoreError::Config(format!(
                    "folder {key}: search.ocr_languages must be 1..=64 chars"
                )));
            }
            if crate::autosort::parse_daily_schedule(&folder.autosort.schedule).is_none() {
                return Err(CoreError::Config(format!(
                    "folder {key}: autosort.schedule must be daily@HH:MM"
                )));
            }
            if folder.include_globs.len() > 100 || folder.exclude_globs.len() > 100 {
                return Err(CoreError::Config(format!(
                    "folder {key}: too many glob patterns (max 100 each)"
                )));
            }
            for groups in [&folder.include_groups, &folder.exclude_groups] {
                if groups.len() > FileType::FILTER_GROUPS.len() {
                    return Err(CoreError::Config(format!(
                        "folder {key}: too many filter groups (max {})",
                        FileType::FILTER_GROUPS.len()
                    )));
                }
                let mut seen = std::collections::HashSet::new();
                for group in groups {
                    if !FileType::FILTER_GROUPS.iter().any(|ty| ty.id() == group) {
                        return Err(CoreError::Config(format!(
                            "folder {key}: unknown filter group {group:?}"
                        )));
                    }
                    if !seen.insert(group.as_str()) {
                        return Err(CoreError::Config(format!(
                            "folder {key}: duplicate filter group {group:?}"
                        )));
                    }
                }
            }
            for pattern in folder
                .include_globs
                .iter()
                .chain(folder.exclude_globs.iter())
            {
                if pattern.trim().is_empty() || pattern.len() > 200 {
                    return Err(CoreError::Config(format!(
                        "folder {key}: glob pattern must be 1..=200 chars"
                    )));
                }
            }
            for (ext, ty) in &folder.type_overrides {
                if ext.is_empty()
                    || ext.starts_with('.')
                    || ext.len() > 32
                    || ty.is_empty()
                    || ty.len() > 32
                {
                    return Err(CoreError::Config(format!(
                        "folder {key}: invalid type override {ext:?} -> {ty:?}"
                    )));
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigNotice {
    RecoveredFromBackup { backup: PathBuf },
    CorruptReset { corrupt: PathBuf },
    UnsupportedVersion { found: u32 },
}

#[derive(Debug)]
pub struct LoadedConfig {
    pub config: AppConfig,
    pub notice: Option<ConfigNotice>,
}

#[derive(Debug)]
enum ReadError {
    NotFound,
    Invalid,
}

fn parse_config(path: &Path) -> Result<AppConfig, ReadError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Err(ReadError::NotFound),
        Err(_) => return Err(ReadError::Invalid),
    };
    let mut config: AppConfig = serde_json::from_str(&text).map_err(|_| ReadError::Invalid)?;
    config.normalize();
    Ok(config)
}

fn read_valid_config(path: &Path) -> Result<AppConfig, ReadError> {
    let config = parse_config(path)?;
    config.validate().map_err(|_| ReadError::Invalid)?;
    Ok(config)
}

fn corrupt_target(path: &Path) -> PathBuf {
    let stamp = Local::now().format("%Y%m%d-%H%M%S");
    let suffix = &Uuid::new_v4().simple().to_string()[..8];
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config.json".to_owned());
    let stem = name.strip_suffix(".json").unwrap_or(&name);
    path.with_file_name(format!("{stem}.corrupt-{stamp}-{suffix}.json"))
}

fn recover(path: &Path) -> LoadedConfig {
    let backup = backup_path(path);
    let corrupt = corrupt_target(path);
    let current_exists = path.exists();
    if let Ok(config) = read_valid_config(&backup) {
        if current_exists {
            let _ = fs::rename(path, &corrupt);
        }
        return LoadedConfig {
            config,
            notice: Some(ConfigNotice::RecoveredFromBackup { backup }),
        };
    }
    if current_exists {
        let _ = fs::rename(path, &corrupt);
    }
    LoadedConfig {
        config: AppConfig::default(),
        notice: Some(ConfigNotice::CorruptReset { corrupt }),
    }
}

/// Loads the config. Never panics on malformed data: falls back to `.bak` or defaults.
pub fn load_config(path: &Path) -> LoadedConfig {
    match parse_config(path) {
        Ok(config) => {
            if config.version > CURRENT_CONFIG_VERSION {
                return LoadedConfig {
                    config: AppConfig::default(),
                    notice: Some(ConfigNotice::UnsupportedVersion {
                        found: config.version,
                    }),
                };
            }
            if config.validate().is_err() {
                return recover(path);
            }
            LoadedConfig {
                config,
                notice: None,
            }
        }
        Err(ReadError::NotFound) => {
            let backup = backup_path(path);
            match read_valid_config(&backup) {
                Ok(config) => {
                    // Restore the missing config file from the valid backup;
                    // failure to rewrite it is not fatal because the loaded
                    // configuration is still valid for this session.
                    if let Ok(bytes) = fs::read(&backup) {
                        let _ = atomic_write(path, &bytes, false);
                    }
                    LoadedConfig {
                        config,
                        notice: Some(ConfigNotice::RecoveredFromBackup { backup }),
                    }
                }
                Err(_) => LoadedConfig {
                    config: AppConfig::default(),
                    notice: None,
                },
            }
        }
        Err(ReadError::Invalid) => recover(path),
    }
}

/// Validates and atomically saves the config (keeping `config.json.bak`).
pub fn save_config(path: &Path, config: &AppConfig) -> Result<(), CoreError> {
    config.validate()?;
    let mut json = serde_json::to_string_pretty(config)
        .map_err(|err| CoreError::Config(format!("cannot serialize config: {err}")))?;
    json.push('\n');
    atomic_write(path, json.as_bytes(), true)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn valid_config() -> AppConfig {
        AppConfig::default()
    }

    #[test]
    fn default_config_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("config.json");
        let mut config = valid_config();
        let folder = dir.path().join("Downloads");
        let settings = config.ensure_folder(&folder);
        settings.conflict_policy = ConflictPolicy::Rename;
        settings.date_source = DateSource::Created;
        settings.folder_language = FolderLanguage::En;
        settings.search.max_file_size_mb = 32;
        settings
            .type_overrides
            .insert("ts".to_owned(), "video".to_owned());

        save_config(&file, &config).expect("save");
        let loaded = load_config(&file);
        assert!(loaded.notice.is_none());
        assert_eq!(loaded.config, config);
        assert!(loaded.config.folder(&folder).is_some());
        assert_eq!(
            loaded.config.folder(&folder).expect("folder").date_source,
            DateSource::Created
        );
        assert_eq!(
            loaded
                .config
                .folder(&folder)
                .expect("folder")
                .type_overrides
                .get("ts"),
            Some(&"video".to_owned())
        );
    }

    #[test]
    fn missing_fields_use_defaults_and_path_from_key() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("config.json");
        fs::write(
            &file,
            r#"{"version":1,"folders":{"D:/Downloads":{"conflict_policy":"skip"}}}"#,
        )
        .expect("write");
        let loaded = load_config(&file);
        assert!(loaded.notice.is_none());
        let folder = loaded.config.folders.get("D:/Downloads").expect("folder");
        assert_eq!(folder.conflict_policy, ConflictPolicy::Skip);
        assert_eq!(folder.date_source, DateSource::Modified);
        assert_eq!(folder.folder_language, FolderLanguage::Ru);
        assert_eq!(folder.path, PathBuf::from("D:/Downloads"));
        assert_eq!(folder.search.max_file_size_mb, 20);
        assert_eq!(loaded.config.ui.window.width, 1200);
    }

    #[test]
    fn legacy_allow_program_files_field_is_ignored_and_dropped() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("config.json");
        fs::write(
            &file,
            r#"{"version":1,"folders":{"D:/Downloads":{"allow_program_files":true,"conflict_policy":"skip"}}}"#,
        )
        .expect("write");
        let loaded = load_config(&file);
        assert!(loaded.notice.is_none());
        let folder = loaded.config.folders.get("D:/Downloads").expect("folder");
        assert_eq!(folder.conflict_policy, ConflictPolicy::Skip);
        save_config(&file, &loaded.config).expect("save");
        let text = fs::read_to_string(&file).expect("read");
        assert!(
            !text.contains("allow_program_files"),
            "removed override must not be written back: {text}"
        );
    }

    #[test]
    fn new_folder_selects_all_filter_groups() {
        let dir = tempfile::tempdir().expect("tempdir");
        let folder = dir.path().join("Downloads");
        let settings = FolderSettings::new(&folder);
        assert_eq!(settings.include_groups, all_filter_group_ids());
        assert_eq!(settings.include_groups.len(), 16);
        assert!(settings.include_groups.contains(&"documents".to_owned()));
        assert!(settings.include_groups.contains(&"other".to_owned()));
        assert!(!settings.include_groups.contains(&"folders".to_owned()));
        assert!(settings.exclude_groups.is_empty());
        assert!(settings.include_globs.is_empty());
    }

    #[test]
    fn version_1_config_migrates_filter_groups_preserving_meaning() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("config.json");
        fs::write(
            &file,
            r#"{
                "version": 1,
                "folders": {
                    "D:/Plain": {"include_globs": [], "exclude_globs": ["*.iso"]},
                    "D:/Manual": {"include_globs": ["*.pdf"], "exclude_globs": []}
                }
            }"#,
        )
        .expect("write");
        let loaded = load_config(&file);
        assert!(loaded.notice.is_none());
        assert_eq!(loaded.config.version, CURRENT_CONFIG_VERSION);
        let plain = loaded.config.folders.get("D:/Plain").expect("plain");
        assert_eq!(
            plain.include_groups,
            all_filter_group_ids(),
            "no include filter in v1 equals all groups now"
        );
        assert!(plain.exclude_groups.is_empty());
        assert_eq!(plain.exclude_globs, vec!["*.iso".to_owned()]);
        let manual = loaded.config.folders.get("D:/Manual").expect("manual");
        assert!(
            manual.include_groups.is_empty(),
            "non-empty include_globs must keep its strict manual restriction"
        );
        assert_eq!(manual.include_globs, vec!["*.pdf".to_owned()]);
        assert!(manual.exclude_groups.is_empty());

        // New folders added afterwards get the default all-groups preset.
        let mut config = loaded.config;
        let fresh = config.ensure_folder(Path::new("D:/Fresh"));
        assert_eq!(fresh.include_groups, all_filter_group_ids());
    }

    #[test]
    fn normalize_dedupes_groups_and_globs_and_canonicalizes_extensions() {
        let mut config = AppConfig::default();
        let folder = config.ensure_folder(Path::new("D:/Downloads"));
        folder.include_globs = vec![
            " *.txt ".to_owned(),
            ".txt".to_owned(),
            "*.TXT".to_owned(),
            "".to_owned(),
            ".tar.gz".to_owned(),
            "*.pdf".to_owned(),
        ];
        folder.include_groups = vec![
            "documents".to_owned(),
            "unknown".to_owned(),
            "photo".to_owned(),
            "documents".to_owned(),
            "folders".to_owned(),
        ];
        folder.exclude_groups = vec!["Other".to_owned(), "bad".to_owned()];
        config.normalize();

        let folder = config.folders.values().next().expect("folder");
        let include = if cfg!(windows) {
            vec![
                "*.txt".to_owned(),
                "*.tar.gz".to_owned(),
                "*.pdf".to_owned(),
            ]
        } else {
            // Exact-case filesystems keep `*.TXT` distinct from `*.txt`.
            vec![
                "*.txt".to_owned(),
                "*.TXT".to_owned(),
                "*.tar.gz".to_owned(),
                "*.pdf".to_owned(),
            ]
        };
        assert_eq!(folder.include_globs, include);
        assert_eq!(
            folder.include_groups,
            vec!["photo".to_owned(), "documents".to_owned()]
        );
        assert_eq!(folder.exclude_groups, vec!["other".to_owned()]);
    }

    #[test]
    fn validation_rejects_unknown_and_duplicate_filter_groups() {
        let mut config = valid_config();
        config
            .ensure_folder(Path::new("D:/Downloads"))
            .include_groups
            .push("not_a_type".to_owned());
        assert!(config.validate().is_err());

        let mut config = valid_config();
        config
            .ensure_folder(Path::new("D:/Downloads"))
            .include_groups = vec!["documents".to_owned(), "documents".to_owned()];
        assert!(config.validate().is_err());

        let mut config = valid_config();
        config
            .ensure_folder(Path::new("D:/Downloads"))
            .include_groups = vec!["folders".to_owned()];
        assert!(config.validate().is_err());
    }

    #[test]
    fn future_version_is_not_modified() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("config.json");
        let original = r#"{"version":99,"ui":{"language":"en"}}"#;
        fs::write(&file, original).expect("write");
        let loaded = load_config(&file);
        assert_eq!(
            loaded.notice,
            Some(ConfigNotice::UnsupportedVersion { found: 99 })
        );
        assert_eq!(loaded.config, AppConfig::default());
        assert_eq!(fs::read_to_string(&file).expect("read"), original);
    }

    #[test]
    fn corrupt_config_recovers_from_backup() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("config.json");
        let mut first = AppConfig::default();
        first.ensure_folder(&dir.path().join("A")).conflict_policy = ConflictPolicy::Rename;
        save_config(&file, &first).expect("save first");
        let mut second = first.clone();
        second.ensure_folder(&dir.path().join("B")).conflict_policy = ConflictPolicy::Skip;
        save_config(&file, &second).expect("save second (creates .bak)");
        fs::write(&file, "{not json").expect("corrupt");

        let loaded = load_config(&file);
        match loaded.notice {
            Some(ConfigNotice::RecoveredFromBackup { backup }) => {
                assert_eq!(backup, backup_path(&file));
            }
            other => panic!("unexpected notice: {other:?}"),
        }
        assert_eq!(
            loaded.config, first,
            "backup holds the previous valid config"
        );
        let corrupt: Vec<_> = fs::read_dir(dir.path())
            .expect("read dir")
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".corrupt-"))
            .collect();
        assert_eq!(
            corrupt.len(),
            1,
            "corrupt file must be preserved: {corrupt:?}"
        );
        assert!(!file.exists(), "corrupt config was moved away");
    }

    #[test]
    fn corrupt_config_without_backup_resets_to_defaults() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("config.json");
        fs::write(&file, "{broken").expect("write");
        let loaded = load_config(&file);
        assert!(matches!(
            loaded.notice,
            Some(ConfigNotice::CorruptReset { .. })
        ));
        assert_eq!(loaded.config, AppConfig::default());
        assert!(!file.exists());
    }

    #[test]
    fn missing_config_recovers_from_backup() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("config.json");
        let mut first = AppConfig::default();
        first.ensure_folder(&dir.path().join("A")).conflict_policy = ConflictPolicy::Rename;
        save_config(&file, &first).expect("save first");
        let mut second = first.clone();
        second.ensure_folder(&dir.path().join("B")).conflict_policy = ConflictPolicy::Skip;
        save_config(&file, &second).expect("save second (creates .bak)");
        fs::remove_file(&file).expect("remove config.json");

        let loaded = load_config(&file);
        match loaded.notice {
            Some(ConfigNotice::RecoveredFromBackup { backup }) => {
                assert_eq!(backup, backup_path(&file));
            }
            other => panic!("unexpected notice: {other:?}"),
        }
        assert_eq!(
            loaded.config, first,
            "missing config.json must be restored from .bak"
        );
        assert!(file.exists(), "config.json must be rewritten from .bak");
        let restored: AppConfig =
            serde_json::from_str(&fs::read_to_string(&file).expect("read restored")).expect("json");
        assert_eq!(restored, first);
    }

    #[test]
    fn missing_config_without_valid_backup_uses_defaults() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("config.json");
        let loaded = load_config(&file);
        assert!(loaded.notice.is_none());
        assert_eq!(loaded.config, AppConfig::default());

        fs::write(backup_path(&file), "{broken").expect("write invalid backup");
        let loaded = load_config(&file);
        assert!(loaded.notice.is_none());
        assert_eq!(loaded.config, AppConfig::default());
    }

    #[test]
    fn validation_rejects_bad_values() {
        let mut config = valid_config();
        config.ui.window.width = 100;
        assert!(config.validate().is_err());

        let mut config = valid_config();
        config.advanced.log_level = "verbose".to_owned();
        assert!(config.validate().is_err());

        let mut config = valid_config();
        let folder = config.ensure_folder(Path::new("D:/Downloads"));
        folder.search.max_file_size_mb = 0;
        assert!(config.validate().is_err());

        let mut config = valid_config();
        let folder = config.ensure_folder(Path::new("D:/Downloads"));
        folder.search.max_text_kb = 4;
        assert!(config.validate().is_err());

        let mut config = valid_config();
        let folder = config.ensure_folder(Path::new("D:/Downloads"));
        folder.exclude_globs.push(String::new());
        assert!(config.validate().is_err());

        let mut config = valid_config();
        {
            let folder = config.ensure_folder(Path::new("D:/Downloads"));
            assert!(!folder.autosort.enabled, "autosort is off by default");
            folder.autosort.schedule = "daily@24:00".to_owned();
        }
        assert!(config.validate().is_err());
        config
            .ensure_folder(Path::new("D:/Downloads"))
            .autosort
            .schedule = "daily@03:00".to_owned();
        assert!(config.validate().is_ok());
    }

    #[test]
    fn remove_folder_removes_by_key() {
        let dir = tempfile::tempdir().expect("tempdir");
        let folder = dir.path().join("Folder");
        let mut config = valid_config();
        config.ensure_folder(&folder);
        assert!(config.folder(&folder).is_some());
        assert!(config.remove_folder(&folder));
        assert!(config.folder(&folder).is_none());
        assert!(!config.remove_folder(&folder));
    }

    #[test]
    fn normalize_lowercases_override_keys() {
        let mut folder = FolderSettings::default();
        folder
            .type_overrides
            .insert(".TS".to_owned(), " Video ".to_owned());
        folder
            .type_overrides
            .insert("".to_owned(), "code".to_owned());
        let mut config = AppConfig::default();
        config.folders.insert("D:/x".to_owned(), folder);
        config.normalize();
        let folder = config.folders.get("D:/x").expect("folder");
        assert_eq!(folder.type_overrides.get("ts"), Some(&"video".to_owned()));
        assert!(!folder.type_overrides.contains_key(""));
    }
}
