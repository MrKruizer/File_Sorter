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
    app.set_t_stub_note(s.get("stub_note").into());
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
    app.set_t_sort_placeholder(s.get("sort_placeholder").into());
    app.set_t_sort_analyze(s.get("sort_analyze").into());
    app.set_t_sort_cancel(s.get("sort_cancel").into());
    app.set_t_sort_policy(s.get("sort_policy").into());
    app.set_t_sort_summary(s.get("sort_summary").into());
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
    app.set_policy_items(ModelRc::new(VecModel::from(policy_labels(language))));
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
