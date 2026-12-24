use crate::AppWindow;
use slint::{ModelRc, SharedString, VecModel};
use sorter_core::config::UiLanguage;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    Ru,
    En,
}

impl Language {
    pub fn toggled(self) -> Self {
        match self {
            Self::Ru => Self::En,
            Self::En => Self::Ru,
        }
    }

    fn raw(self) -> &'static str {
        match self {
            Self::Ru => include_str!("../i18n/ru.json"),
            Self::En => include_str!("../i18n/en.json"),
        }
    }
}

impl From<UiLanguage> for Language {
    fn from(value: UiLanguage) -> Self {
        match value {
            UiLanguage::Ru => Self::Ru,
            UiLanguage::En => Self::En,
        }
    }
}

impl From<Language> for UiLanguage {
    fn from(value: Language) -> Self {
        match value {
            Language::Ru => UiLanguage::Ru,
            Language::En => UiLanguage::En,
        }
    }
}

pub struct Strings(HashMap<String, String>);

impl Strings {
    pub fn load(language: Language) -> Self {
        let map = serde_json::from_str(language.raw())
            .expect("embedded i18n dictionary must be valid JSON");
        Self(map)
    }

    pub fn get<'a>(&'a self, key: &'a str) -> &'a str {
        self.0.get(key).map(String::as_str).unwrap_or(key)
    }

    pub fn text(&self, key: &str) -> String {
        self.get(key).to_owned()
    }

    pub fn format(&self, key: &str, args: &[(&str, &str)]) -> String {
        let mut result = self.text(key);
        for (name, value) in args {
            result = result.replace(&format!("{{{name}}}"), value);
        }
        result
    }
}

fn model(strings: &Strings, keys: &[&str]) -> ModelRc<SharedString> {
    let items: Vec<SharedString> = keys
        .iter()
        .map(|key| SharedString::from(strings.get(key)))
        .collect();
    ModelRc::new(VecModel::from(items))
}

pub fn policy_labels(language: Language) -> Vec<SharedString> {
    let s = Strings::load(language);
    [
        "sort_policy_ask",
        "sort_policy_rename",
        "sort_policy_skip",
        "sort_policy_overwrite",
    ]
    .iter()
    .map(|key| SharedString::from(s.get(key)))
    .collect()
}

pub fn apply_language(app: &AppWindow, language: Language) {
    let s = Strings::load(language);
    app.set_t_app_title(s.get("app_title").into());
    app.set_t_language(s.get("language_switch").into());
    app.set_t_only_move(s.get("only_move").into());
    app.set_t_status(s.get("status_ready").into());
    app.set_t_version(format!("v{}", sorter_core::CORE_VERSION).into());
    app.set_tab_titles(model(
        &s,
        &[
            "tab_sort",
            "tab_overview",
            "tab_search",
            "tab_settings",
            "tab_journal",
        ],
    ));
    app.set_tab_headings(model(
        &s,
        &[
            "heading_sort",
            "heading_overview",
            "heading_search",
            "heading_settings",
            "heading_journal",
        ],
    ));
    app.set_tab_hints(model(
        &s,
        &[
            "hint_sort",
            "hint_overview",
            "hint_search",
            "hint_settings",
            "hint_journal",
        ],
    ));

    app.set_t_sort_folder(s.get("sort_folder").into());
    app.set_t_sort_add(s.get("sort_add").into());
    app.set_t_sort_browse(s.get("sort_browse").into());
    app.set_t_sort_path_ignore(s.get("plan_path_ignore").into());
    app.set_t_sort_path_proceed(s.get("plan_path_proceed").into());
    app.set_t_sort_placeholder(s.get("sort_placeholder").into());
    app.set_t_sort_analyze(s.get("sort_analyze").into());
    app.set_t_sort_cancel(s.get("sort_cancel").into());
    app.set_t_sort_policy(s.get("sort_policy").into());
    app.set_t_sort_summary(s.get("sort_summary").into());
    app.set_t_sort_col_folder(s.get("sort_batch_col_folder").into());
    app.set_t_sort_col_source(s.get("sort_col_source").into());
    app.set_t_sort_col_target(s.get("sort_col_target").into());
    app.set_t_sort_col_kind(s.get("sort_col_kind").into());
    app.set_t_sort_col_date(s.get("sort_col_date").into());
    app.set_t_sort_col_size(s.get("sort_col_size").into());
    app.set_t_sort_col_status(s.get("sort_col_status").into());
    app.set_t_sort_empty_folders(s.get("sort_empty_folders").into());
    app.set_t_sort_empty_plan(s.get("sort_empty_plan").into());
    app.set_t_sort_conflict(s.get("sort_conflict").into());
    app.set_t_sort_conflict_message(s.get("sort_conflict_message").into());
    app.set_t_sort_rename(s.get("sort_rename").into());
    app.set_t_sort_skip(s.get("sort_skip").into());
    app.set_t_sort_overwrite(s.get("sort_overwrite").into());
    app.set_t_sort_apply_all(s.get("sort_apply_all").into());
    app.set_t_sort_batch(s.get("sort_batch_button").into());
    app.set_t_sort_batch_title(s.get("sort_batch_title").into());
    app.set_t_sort_batch_all(s.get("sort_batch_all").into());
    app.set_t_sort_batch_none(s.get("sort_batch_none").into());
    app.set_policy_items(ModelRc::new(VecModel::from(policy_labels(language))));

    // Overview tab (static labels).
    app.set_t_overview_refresh(s.get("overview_refresh").into());
    app.set_t_overview_open_folder(s.get("overview_open_folder").into());
    app.set_t_overview_tree_title(s.get("overview_tree_title").into());
    app.set_t_overview_tree_hint(s.get("overview_tree_hint").into());
    app.set_t_overview_select_day(s.get("overview_select_day").into());
    app.set_t_overview_open(s.get("overview_open").into());
    app.set_t_overview_reveal(s.get("overview_reveal").into());
    app.set_t_overview_copy(s.get("overview_copy_path").into());
    app.set_t_overview_col_name(s.get("overview_col_name").into());
    app.set_t_overview_col_type(s.get("overview_col_type").into());
    app.set_t_overview_col_size(s.get("overview_col_size").into());
    app.set_t_overview_col_modified(s.get("overview_col_modified").into());
    app.set_t_overview_load_more(s.get("overview_load_more").into());
    app.set_t_overview_go_sort(s.get("overview_go_sort").into());
    app.set_t_overview_no_folders(s.get("overview_no_folders").into());
    app.set_t_overview_empty(s.get("overview_empty").into());
    app.set_t_overview_loading(s.get("overview_loading").into());

    // Search tab (static labels).
    app.set_t_search_mode_search(s.get("search_view_search").into());
    app.set_t_search_mode_duplicates(s.get("search_view_duplicates").into());
    app.set_t_dup_scan(s.get("dup_scan").into());
    app.set_t_dup_rescan(s.get("dup_rescan").into());
    app.set_t_dup_hint(s.get("dup_hint").into());
    app.set_t_dup_results_title(s.get("dup_results_title").into());
    app.set_t_dup_col_file(s.get("dup_col_file").into());
    app.set_t_dup_col_path(s.get("dup_col_path").into());
    app.set_t_dup_col_size(s.get("dup_col_size").into());
    app.set_t_dup_export_csv(s.get("dup_export_csv").into());
    app.set_t_dup_export_txt(s.get("dup_export_txt").into());
    app.set_t_search_index(s.get("search_index").into());
    app.set_t_search_find(s.get("search_find").into());
    app.set_t_search_clear(s.get("search_clear").into());
    app.set_t_search_placeholder(s.get("search_placeholder").into());
    app.set_t_search_mode(s.get("search_mode").into());
    app.set_t_search_mode_name(s.get("search_mode_name").into());
    app.set_t_search_mode_content(s.get("search_mode_content").into());
    app.set_t_search_mode_both(s.get("search_mode_both").into());
    app.set_t_search_words(s.get("search_words").into());
    app.set_t_search_words_all(s.get("search_words_all").into());
    app.set_t_search_words_any(s.get("search_words_any").into());
    app.set_t_search_regex(s.get("search_regex").into());
    app.set_t_search_case(s.get("search_case").into());
    app.set_t_search_type(s.get("search_type").into());
    app.set_t_search_extensions(s.get("search_extensions").into());
    app.set_t_search_extensions_placeholder(s.get("search_extensions_placeholder").into());
    app.set_t_search_date(s.get("search_date").into());
    app.set_t_search_date_from_placeholder(s.get("search_date_from_placeholder").into());
    app.set_t_search_date_to_placeholder(s.get("search_date_to_placeholder").into());
    app.set_t_search_size(s.get("search_size").into());
    app.set_t_search_size_from_placeholder(s.get("search_size_from_placeholder").into());
    app.set_t_search_size_to_placeholder(s.get("search_size_to_placeholder").into());
    app.set_t_search_ocr(s.get("search_ocr").into());
    app.set_t_search_slow_hint(s.get("search_slow_hint").into());
    app.set_t_search_no_folders(s.get("search_no_folders").into());
    app.set_t_search_go_sort(s.get("search_go_sort").into());
    app.set_t_search_col_name_path(s.get("search_col_name_path").into());
    app.set_t_search_col_snippet(s.get("search_col_snippet").into());

    // Settings tab (static labels).
    app.set_t_settings_folders_title(s.get("settings_folders_title").into());
    app.set_t_settings_general(s.get("settings_general").into());
    app.set_t_settings_no_folders(s.get("settings_no_folders").into());
    app.set_t_settings_select_folder(s.get("settings_select_folder").into());
    app.set_t_settings_path(s.get("settings_path").into());
    app.set_t_settings_guard_allowed(s.get("settings_guard_allowed").into());
    app.set_t_settings_guard_blocked(s.get("settings_guard_blocked").into());
    app.set_t_settings_date(s.get("settings_date").into());
    app.set_t_settings_date_hint(s.get("settings_date_hint").into());
    app.set_date_source_items(model(
        &s,
        &[
            "settings_date_modified",
            "settings_date_created",
            "settings_date_accessed",
            "settings_date_exif",
        ],
    ));
    app.set_t_settings_conflicts(s.get("settings_conflicts").into());
    app.set_t_settings_move_subfolders(s.get("settings_move_subfolders").into());
    app.set_t_settings_move_subfolders_hint(s.get("settings_move_subfolders_hint").into());
    app.set_t_settings_filters(s.get("settings_filters").into());
    app.set_t_settings_include_globs(s.get("settings_include_globs").into());
    app.set_t_settings_exclude_globs(s.get("settings_exclude_globs").into());
    app.set_t_settings_globs_placeholder(s.get("settings_globs_placeholder").into());
    app.set_t_settings_filters_hint(s.get("settings_filters_hint").into());
    app.set_t_settings_groups_all(s.get("settings_groups_all").into());
    app.set_t_settings_groups_none(s.get("settings_groups_none").into());
    app.set_t_settings_search(s.get("settings_search").into());
    app.set_t_settings_index_content(s.get("settings_index_content").into());
    app.set_t_settings_index_hint(s.get("settings_index_hint").into());
    app.set_t_settings_max_size(s.get("settings_max_size").into());
    app.set_t_settings_max_text(s.get("settings_max_text").into());
    app.set_t_settings_ocr(s.get("settings_ocr").into());
    app.set_t_settings_include_ocr(s.get("settings_include_ocr").into());
    app.set_t_settings_autosort(s.get("settings_autosort").into());
    app.set_t_settings_autosort_enabled(s.get("settings_autosort_enabled").into());
    app.set_t_settings_autosort_logon(s.get("settings_autosort_logon").into());
    app.set_t_settings_autosort_schedule(s.get("settings_autosort_schedule").into());
    app.set_t_settings_autosort_schedule_label(s.get("settings_autosort_schedule_label").into());
    app.set_t_settings_autosort_hint(s.get("settings_autosort_hint").into());
    app.set_t_settings_folder_lang(s.get("settings_folder_lang").into());
    app.set_folder_lang_items(model(
        &s,
        &["settings_folder_lang_ru", "settings_folder_lang_en"],
    ));
    app.set_t_settings_lang_mismatch(s.get("settings_lang_mismatch").into());
    app.set_t_settings_reset(s.get("settings_reset").into());
    app.set_t_settings_remove_folder(s.get("settings_remove_folder").into());
    app.set_t_settings_saving(s.get("settings_saving").into());
    app.set_t_settings_saved(s.get("settings_saved").into());
    app.set_t_settings_folder_missing(s.get("settings_folder_missing").into());
    app.set_t_settings_interface(s.get("settings_interface").into());
    app.set_t_settings_language(s.get("settings_language").into());
    app.set_ui_language_items(model(&s, &["settings_language_ru", "settings_language_en"]));
    app.set_t_settings_theme(s.get("settings_theme").into());
    app.set_theme_items(model(
        &s,
        &[
            "settings_theme_system",
            "settings_theme_light",
            "settings_theme_dark",
        ],
    ));
    app.set_t_settings_shortcuts(s.get("settings_shortcuts").into());
    app.set_t_settings_data(s.get("settings_data").into());
    app.set_t_settings_data_dir(s.get("settings_data_dir").into());
    app.set_t_settings_data_hint(s.get("settings_data_hint").into());
    app.set_t_settings_about(s.get("settings_about").into());
    app.set_t_settings_logging(s.get("settings_logging").into());
    app.set_t_settings_log_level(s.get("settings_log_level").into());
    app.set_log_level_items(model(
        &s,
        &[
            "settings_log_error",
            "settings_log_warn",
            "settings_log_info",
            "settings_log_debug",
        ],
    ));
    app.set_settings_about_text(
        s.format(
            "settings_about_text",
            &[("version", sorter_core::CORE_VERSION)],
        )
        .into(),
    );
    app.set_confirm_cancel_label(s.get("confirm_cancel").into());

    // Journal tab (static labels).
    app.set_t_journal_folder(s.get("journal_folder").into());
    app.set_t_journal_refresh(s.get("journal_refresh").into());
    app.set_t_journal_empty(s.get("journal_empty").into());
    app.set_t_journal_select(s.get("journal_select").into());
    app.set_t_journal_col_source(s.get("journal_col_source").into());
    app.set_t_journal_col_target(s.get("journal_col_target").into());
    app.set_t_journal_col_status(s.get("journal_col_status").into());
    app.set_t_journal_col_reason(s.get("journal_col_reason").into());
    app.set_t_journal_undo(s.get("journal_undo").into());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictionaries_have_same_keys_and_no_empty_values() {
        let ru = Strings::load(Language::Ru);
        let en = Strings::load(Language::En);
        let mut ru_keys: Vec<&String> = ru.0.keys().collect();
        let mut en_keys: Vec<&String> = en.0.keys().collect();
        ru_keys.sort();
        en_keys.sort();
        assert_eq!(
            ru_keys, en_keys,
            "RU and EN dictionaries must have the same keys"
        );
        for (key, value) in ru.0.iter().chain(en.0.iter()) {
            assert!(!value.trim().is_empty(), "empty translation for key {key}");
        }
    }

    #[test]
    fn format_replaces_placeholders() {
        let s = Strings::load(Language::Ru);
        let text = s.format("error_unresolved", &[("n", "3")]);
        assert!(text.contains('3'));
        assert!(!text.contains("{n}"));
    }
}
