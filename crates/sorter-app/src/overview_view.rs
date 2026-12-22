//! Pure formatting helpers for the Overview tab (testable without a GUI).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, Local};
use sorter_core::classify::FileType;
use sorter_core::config::FolderLanguage;

use crate::i18n::{Language, Strings};

/// Formats a modification time in local time: `DD.MM.YYYY HH:MM` for RU,
/// `YYYY-MM-DD HH:MM` for EN. Missing timestamps render as an em dash.
pub fn format_modified(time: Option<SystemTime>, language: Language) -> String {
    let Some(time) = time else {
        return "—".to_owned();
    };
    let dt: DateTime<Local> = time.into();
    match language {
        Language::Ru => dt.format("%d.%m.%Y %H:%M").to_string(),
        Language::En => dt.format("%Y-%m-%d %H:%M").to_string(),
    }
}

/// Label of a type filter chip: `All (N)` or `<Type folder name> (N)`.
pub fn chip_label(
    s: &Strings,
    folder_language: FolderLanguage,
    filter: Option<FileType>,
    count: usize,
) -> String {
    match filter {
        None => s.format("overview_type_all", &[("n", &count.to_string())]),
        Some(ty) => format!("{} ({count})", ty.folder_name(folder_language)),
    }
}

/// Approximate pixel width of a chip for the given label (13px font plus
/// horizontal padding), enough to avoid eliding labels in the horizontal
/// chip strip.
pub fn chip_width(label: &str) -> i32 {
    let chars = label.chars().count() as f32;
    ((chars * 7.4 + 32.0).ceil() as i32).max(76)
}

/// Row label of a year/month/day node: zero-padded to 4/2/2 digits.
pub fn tree_label(level: usize, value: u32) -> String {
    match level {
        0 => format!("{value:04}"),
        _ => format!("{value:02}"),
    }
}

/// True when `path` is clicked again within `interval` of the previous click
/// on the same path (used to detect double-clicks on day rows, because the
/// rebuilt Slint row items reset Slint's own click counter).
pub fn is_double_click(
    previous: Option<&(PathBuf, Instant)>,
    path: &Path,
    now: Instant,
    interval: Duration,
) -> bool {
    previous.is_some_and(|(last_path, last_time)| {
        last_path == path && now.saturating_duration_since(*last_time) <= interval
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn modified_time_is_formatted_per_language() {
        assert_eq!(format_modified(None, Language::Ru), "—");
        assert_eq!(format_modified(None, Language::En), "—");
        let time = Some(UNIX_EPOCH + Duration::from_secs(1_600_000_000));
        let ru = format_modified(time, Language::Ru);
        let en = format_modified(time, Language::En);
        assert_eq!(ru.len(), 16, "{ru}");
        assert_eq!(en.len(), 16, "{en}");
        assert_eq!(&ru[2..3], ".");
        assert_eq!(&ru[5..6], ".");
        assert_eq!(&ru[13..14], ":");
        assert_eq!(&en[4..5], "-");
        assert_eq!(&en[7..8], "-");
        assert_eq!(&en[13..14], ":");
    }

    #[test]
    fn chip_labels_use_folder_language_and_counts() {
        let ru = Strings::load(Language::Ru);
        let en = Strings::load(Language::En);
        assert_eq!(chip_label(&ru, FolderLanguage::Ru, None, 5), "Все (5)");
        assert_eq!(chip_label(&en, FolderLanguage::En, None, 5), "All (5)");
        assert_eq!(
            chip_label(&ru, FolderLanguage::En, Some(FileType::Photo), 3),
            "Photos (3)"
        );
        assert_eq!(
            chip_label(&ru, FolderLanguage::Ru, Some(FileType::Folders), 2),
            "Папки (2)"
        );
        assert_eq!(
            chip_label(&ru, FolderLanguage::Ru, Some(FileType::Documents), 1),
            "Текстовые документы (1)"
        );
    }

    #[test]
    fn chip_width_grows_with_label_and_has_minimum() {
        assert_eq!(chip_width("A"), 76);
        assert!(chip_width("Текстовые документы (12)") > chip_width("Фото (1)"));
        assert!(chip_width("Текстовые документы (12)") >= 180);
    }

    #[test]
    fn tree_labels_are_zero_padded() {
        assert_eq!(tree_label(0, 2026), "2026");
        assert_eq!(tree_label(1, 3), "03");
        assert_eq!(tree_label(2, 9), "09");
    }

    #[test]
    fn double_click_requires_same_path_within_interval() {
        let t0 = Instant::now();
        let interval = Duration::from_millis(500);
        let a = PathBuf::from("/tmp/a.txt");
        let b = PathBuf::from("/tmp/b.txt");
        let previous = Some((a.clone(), t0));
        assert!(is_double_click(
            previous.as_ref(),
            &a,
            t0 + Duration::from_millis(300),
            interval
        ));
        assert!(is_double_click(
            previous.as_ref(),
            &a,
            t0 + Duration::from_millis(500),
            interval
        ));
        assert!(!is_double_click(
            previous.as_ref(),
            &a,
            t0 + Duration::from_millis(501),
            interval
        ));
        assert!(!is_double_click(
            previous.as_ref(),
            &b,
            t0 + Duration::from_millis(100),
            interval
        ));
        assert!(!is_double_click(None, &a, t0, interval));
    }
}
