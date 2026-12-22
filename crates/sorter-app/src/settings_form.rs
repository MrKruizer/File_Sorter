//! Parsing and validation helpers for the Settings tab.

use std::fs;
use std::path::Path;

use sorter_core::classify::FileType;
use sorter_core::config::FolderLanguage;

/// Parses a comma/semicolon/newline separated glob list.
///
/// Mirrors `AppConfig::validate` limits: at most 100 patterns, each 1..=200 bytes.
pub fn parse_globs(text: &str) -> Result<Vec<String>, ()> {
    let patterns: Vec<String> = text
        .split([',', ';', '\n'])
        .map(str::trim)
        .filter(|pattern| !pattern.is_empty())
        .map(str::to_owned)
        .collect();
    if patterns.len() > 100 || patterns.iter().any(|pattern| pattern.len() > 200) {
        Err(())
    } else {
        Ok(patterns)
    }
}

pub fn format_globs(globs: &[String]) -> String {
    globs.join(", ")
}

/// Parses an integer field; returns `None` outside the inclusive range.
pub fn parse_number(text: &str, min: u32, max: u32) -> Option<u32> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    trimmed
        .parse::<u32>()
        .ok()
        .filter(|value| (min..=max).contains(value))
}

/// True when `parent/YYYY/MM/DD` contains type folders named in the *other* language.
///
/// Used to warn before switching `folder_language`, because mixing names in one
/// date tree makes the structure harder to read.
pub fn folder_has_other_language_folders(parent: &Path, current: FolderLanguage) -> bool {
    let other = match current {
        FolderLanguage::Ru => FolderLanguage::En,
        FolderLanguage::En => FolderLanguage::Ru,
    };
    let other_names: Vec<String> = FileType::ALL
        .iter()
        .map(|ty| ty.folder_name(other).to_lowercase())
        .collect();

    let Ok(years) = fs::read_dir(parent) else {
        return false;
    };
    for year in years.flatten() {
        if !is_numeric_name(&year.file_name().to_string_lossy(), 4) {
            continue;
        }
        let Ok(months) = fs::read_dir(year.path()) else {
            continue;
        };
        for month in months.flatten() {
            if !is_numeric_name(&month.file_name().to_string_lossy(), 2) {
                continue;
            }
            let Ok(days) = fs::read_dir(month.path()) else {
                continue;
            };
            for day in days.flatten() {
                if !is_numeric_name(&day.file_name().to_string_lossy(), 2) {
                    continue;
                }
                let Ok(type_dirs) = fs::read_dir(day.path()) else {
                    continue;
                };
                for type_dir in type_dirs.flatten() {
                    if !type_dir.path().is_dir() {
                        continue;
                    }
                    let name = type_dir.file_name().to_string_lossy().to_lowercase();
                    if other_names.iter().any(|other| other == &name) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn is_numeric_name(name: &str, len: usize) -> bool {
    name.len() == len && name.bytes().all(|byte| byte.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn globs_are_split_trimmed_and_limited() {
        assert_eq!(
            parse_globs(" *.pdf , *.docx;*.txt\n\n").expect("valid"),
            vec!["*.pdf".to_owned(), "*.docx".to_owned(), "*.txt".to_owned()]
        );
        assert_eq!(parse_globs("   ").expect("empty"), Vec::<String>::new());
        assert!(parse_globs(&"a".repeat(201)).is_err());
        let too_many = (0..101).map(|_| "*.x").collect::<Vec<_>>().join(",");
        assert!(parse_globs(&too_many).is_err());
        assert_eq!(
            format_globs(&["*.pdf".to_owned(), "*.docx".to_owned()]),
            "*.pdf, *.docx"
        );
    }

    #[test]
    fn numbers_respect_inclusive_range() {
        assert_eq!(parse_number("20", 1, 512), Some(20));
        assert_eq!(parse_number(" 512 ", 1, 512), Some(512));
        assert_eq!(parse_number("0", 1, 512), None);
        assert_eq!(parse_number("513", 1, 512), None);
        assert_eq!(parse_number("", 1, 512), None);
        assert_eq!(parse_number("abc", 1, 512), None);
        assert_eq!(parse_number("-5", 1, 512), None);
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp");
        fs::create_dir_all(&base).expect("create test temp base");
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let dir = base.join(format!(
            "sorter-settings-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn detects_other_language_type_folders_in_dated_tree() {
        let dir = temp_dir("lang");
        let day = dir.join("2020").join("09").join("13");
        fs::create_dir_all(day.join("Photos")).expect("mkdir");
        assert!(
            folder_has_other_language_folders(&dir, FolderLanguage::Ru),
            "English 'Photos' is the other language for RU"
        );
        assert!(!folder_has_other_language_folders(&dir, FolderLanguage::En));

        fs::remove_dir_all(day.join("Photos")).expect("cleanup");
        fs::create_dir_all(day.join("Фото")).expect("mkdir");
        assert!(!folder_has_other_language_folders(&dir, FolderLanguage::Ru));
        assert!(folder_has_other_language_folders(&dir, FolderLanguage::En));

        // Non-date directories and non-numeric containers are ignored.
        fs::remove_dir_all(&dir).expect("cleanup temp dir");
        fs::create_dir_all(dir.join("notes").join("Photos")).expect("mkdir");
        assert!(!folder_has_other_language_folders(&dir, FolderLanguage::Ru));
        fs::remove_dir_all(&dir).expect("cleanup temp dir");
    }
}
