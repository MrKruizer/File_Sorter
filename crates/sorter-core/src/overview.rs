//! Read-only overview of the dated folder structure produced by sorting
//! (`<parent>/YYYY/MM/DD/<type folder>/...`).
//!
//! The tree is built only from direct children of the parent that have the
//! shape of date containers (`YYYY` → `MM` → `DD`); unrelated folders and files
//! in the parent are ignored. For every day the direct items of its type
//! folders are collected: files keep the type of their type folder, folders
//! (normally inside the `Folders`/`Папки` folder) are reported as
//! [`FileType::Folders`] with their recursive size. Symlinks are skipped so a
//! scan can never loop.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::classify::{classify_name, FileType};
use crate::config::FolderLanguage;
use crate::error::CoreError;

/// Dated structure of one saved parent folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverviewTree {
    pub parent: PathBuf,
    /// Years sorted descending (newest first).
    pub years: Vec<YearNode>,
    /// Total number of top-level items across all days (files + folders).
    pub item_count: u64,
    /// Total size in bytes (folders include their nested files).
    pub total_size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YearNode {
    pub year: u32,
    /// Months sorted descending.
    pub months: Vec<MonthNode>,
    pub item_count: u64,
    pub total_size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonthNode {
    pub month: u32,
    /// Days sorted descending.
    pub days: Vec<DayNode>,
    pub item_count: u64,
    pub total_size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayNode {
    pub day: u32,
    pub path: PathBuf,
    pub item_count: u64,
    pub total_size: u64,
}

/// Key of a day node: `(year, month, day)`.
pub type DayKey = (u32, u32, u32);

impl OverviewTree {
    /// Finds a day node by `(year, month, day)`.
    pub fn find_day(&self, key: DayKey) -> Option<&DayNode> {
        let (year, month, day) = key;
        self.years
            .iter()
            .find(|node| node.year == year)?
            .months
            .iter()
            .find(|node| node.month == month)?
            .days
            .iter()
            .find(|node| node.day == day)
    }

    /// Newest day in the tree. Years, months and days are sorted descending,
    /// so the first day found is the newest one.
    pub fn newest_day(&self) -> Option<DayKey> {
        for year in &self.years {
            for month in &year.months {
                if let Some(day) = month.days.first() {
                    return Some((year.year, month.month, day.day));
                }
            }
        }
        None
    }

    /// Newest day within `year`.
    pub fn newest_day_in_year(&self, year: u32) -> Option<DayKey> {
        let node = self.years.iter().find(|node| node.year == year)?;
        for month in &node.months {
            if let Some(day) = month.days.first() {
                return Some((year, month.month, day.day));
            }
        }
        None
    }

    /// Newest day within `year`/`month`.
    pub fn newest_day_in_month(&self, year: u32, month: u32) -> Option<DayKey> {
        let node = self
            .years
            .iter()
            .find(|node| node.year == year)?
            .months
            .iter()
            .find(|node| node.month == month)?;
        node.days.first().map(|day| (year, month, day.day))
    }
}

/// One top-level item of a day: a file from a type folder or a folder from
/// the `Folders`/`Папки` folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayEntry {
    pub name: String,
    pub path: PathBuf,
    pub file_type: FileType,
    pub is_dir: bool,
    /// File size, or recursive folder size.
    pub size: u64,
    pub modified: Option<SystemTime>,
}

/// Contents of one day directory, sorted by name (case-insensitive).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayContents {
    pub path: PathBuf,
    pub entries: Vec<DayEntry>,
    pub total_size: u64,
}

impl DayContents {
    /// Non-zero counts per type in the canonical [`FileType::ALL`] order.
    pub fn type_counts(&self) -> Vec<(FileType, usize)> {
        FileType::ALL
            .iter()
            .filter_map(|ty| {
                let count = self
                    .entries
                    .iter()
                    .filter(|entry| entry.file_type == *ty)
                    .count();
                (count > 0).then_some((*ty, count))
            })
            .collect()
    }

    pub fn has_type(&self, ty: FileType) -> bool {
        self.entries.iter().any(|entry| entry.file_type == ty)
    }
}

/// Scans the dated subfolders of `parent`.
///
/// Fails only when `parent` itself cannot be read (for example, access is
/// denied). Unreadable nested date folders are reported as empty.
pub fn scan_overview(parent: &Path) -> Result<OverviewTree, CoreError> {
    let mut years: Vec<YearNode> = Vec::new();
    for entry in fs::read_dir(parent)? {
        let Ok(entry) = entry else { continue };
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(year) = parse_year(name) else {
            continue;
        };

        let mut months: Vec<MonthNode> = Vec::new();
        let Ok(month_entries) = fs::read_dir(entry.path()) else {
            continue;
        };
        for month_entry in month_entries.flatten() {
            if !is_dir_entry(&month_entry) {
                continue;
            }
            let mname = month_entry.file_name();
            let Some(mname) = mname.to_str() else {
                continue;
            };
            let Some(month) = parse_month(mname) else {
                continue;
            };

            let mut days: Vec<DayNode> = Vec::new();
            let Ok(day_entries) = fs::read_dir(month_entry.path()) else {
                continue;
            };
            for day_entry in day_entries.flatten() {
                if !is_dir_entry(&day_entry) {
                    continue;
                }
                let dname = day_entry.file_name();
                let Some(dname) = dname.to_str() else {
                    continue;
                };
                let Some(day) = parse_day(dname) else {
                    continue;
                };
                if !valid_date(year, month, day) {
                    continue;
                }
                let path = day_entry.path();
                let (item_count, total_size) = read_day(&path)
                    .map(|contents| (contents.entries.len() as u64, contents.total_size))
                    .unwrap_or((0, 0));
                days.push(DayNode {
                    day,
                    path,
                    item_count,
                    total_size,
                });
            }
            if days.is_empty() {
                continue;
            }
            days.sort_by_key(|day| std::cmp::Reverse(day.day));
            let item_count = days.iter().map(|day| day.item_count).sum();
            let total_size = days.iter().map(|day| day.total_size).sum();
            months.push(MonthNode {
                month,
                days,
                item_count,
                total_size,
            });
        }
        if months.is_empty() {
            continue;
        }
        months.sort_by_key(|month| std::cmp::Reverse(month.month));
        let item_count = months.iter().map(|month| month.item_count).sum();
        let total_size = months.iter().map(|month| month.total_size).sum();
        years.push(YearNode {
            year,
            months,
            item_count,
            total_size,
        });
    }
    years.sort_by_key(|year| std::cmp::Reverse(year.year));
    let item_count = years.iter().map(|year| year.item_count).sum();
    let total_size = years.iter().map(|year| year.total_size).sum();
    Ok(OverviewTree {
        parent: parent.to_path_buf(),
        years,
        item_count,
        total_size,
    })
}

/// Loads the top-level items of one day directory.
pub fn load_day(day_dir: &Path) -> Result<DayContents, CoreError> {
    Ok(read_day(day_dir)?)
}

/// Maps a type folder name (Russian or English, case-insensitive) to its
/// [`FileType`]. Unknown folder names return `None`.
pub fn type_folder_file_type(name: &str) -> Option<FileType> {
    let lower = name.to_lowercase();
    FileType::ALL.into_iter().find(|ty| {
        ty.folder_name(FolderLanguage::Ru).to_lowercase() == lower
            || ty.folder_name(FolderLanguage::En).to_lowercase() == lower
    })
}

fn read_day(day_dir: &Path) -> io::Result<DayContents> {
    let overrides = BTreeMap::new();
    let mut entries: Vec<DayEntry> = Vec::new();
    for entry in fs::read_dir(day_dir)? {
        let Ok(entry) = entry else { continue };
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            let folder_name = entry.file_name().to_string_lossy().into_owned();
            let type_folder = type_folder_file_type(&folder_name);
            let Ok(children) = fs::read_dir(&path) else {
                continue;
            };
            for child in children.flatten() {
                let Ok(child_type) = child.file_type() else {
                    continue;
                };
                if child_type.is_symlink() {
                    continue;
                }
                let child_path = child.path();
                let child_name = child.file_name().to_string_lossy().into_owned();
                if child_type.is_dir() {
                    let meta = fs::metadata(&child_path).ok();
                    let size = dir_size(&child_path);
                    entries.push(DayEntry {
                        name: child_name,
                        path: child_path,
                        file_type: FileType::Folders,
                        is_dir: true,
                        size,
                        modified: meta.and_then(|meta| meta.modified().ok()),
                    });
                } else if child_type.is_file() {
                    let meta = child.metadata().ok();
                    let entry_type = match type_folder {
                        Some(FileType::Folders) => classify_name(&child_name, &overrides),
                        Some(ty) => ty,
                        None => FileType::Other,
                    };
                    entries.push(DayEntry {
                        name: child_name,
                        path: child_path,
                        file_type: entry_type,
                        is_dir: false,
                        size: meta.as_ref().map(|meta| meta.len()).unwrap_or(0),
                        modified: meta.and_then(|meta| meta.modified().ok()),
                    });
                }
            }
        } else if file_type.is_file() {
            // A loose file directly in the day directory (not inside a type
            // folder) is still shown, classified by its name.
            let name = entry.file_name().to_string_lossy().into_owned();
            let meta = entry.metadata().ok();
            entries.push(DayEntry {
                name: name.clone(),
                path,
                file_type: classify_name(&name, &overrides),
                is_dir: false,
                size: meta.as_ref().map(|meta| meta.len()).unwrap_or(0),
                modified: meta.and_then(|meta| meta.modified().ok()),
            });
        }
    }
    entries.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
    let total_size = entries.iter().map(|entry| entry.size).sum();
    Ok(DayContents {
        path: day_dir.to_path_buf(),
        entries,
        total_size,
    })
}

fn is_dir_entry(entry: &fs::DirEntry) -> bool {
    entry.file_type().map(|ty| ty.is_dir()).unwrap_or(false)
}

fn dir_size(root: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                stack.push(entry.path());
            } else if file_type.is_file() {
                if let Ok(meta) = entry.metadata() {
                    total = total.saturating_add(meta.len());
                }
            }
        }
    }
    total
}

fn digits_value(text: &str, digits: usize) -> Option<u32> {
    if text.len() != digits || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn parse_year(name: &str) -> Option<u32> {
    let value = digits_value(name, 4)?;
    (value >= 1).then_some(value)
}

fn parse_month(name: &str) -> Option<u32> {
    let value = digits_value(name, 2)?;
    (1..=12).contains(&value).then_some(value)
}

fn parse_day(name: &str) -> Option<u32> {
    let value = digits_value(name, 2)?;
    (1..=31).contains(&value).then_some(value)
}

fn is_leap_year(year: u32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn valid_date(year: u32, month: u32, day: u32) -> bool {
    day >= 1 && day <= days_in_month(year, month)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        fs::write(path, bytes).expect("write");
    }

    #[test]
    fn scan_builds_sorted_tree_with_counts_sizes_and_ignores_noise() {
        let base = tempfile::tempdir().expect("tempdir");
        let parent = base.path().join("Downloads");

        write(&parent.join("2026/12/21/Фото/a.jpg"), b"abc");
        write(&parent.join("2026/12/21/Фото/b.png"), b"abcd");
        write(
            &parent.join("2026/12/21/Текстовые документы/note.txt"),
            b"hello",
        );
        write(
            &parent.join("2026/12/21/Папки/project/inner.bin"),
            b"0123456789",
        );
        write(&parent.join("2026/12/21/Папки/project/deeper/x.txt"), b"xy");
        write(&parent.join("2026/11/30/Прочее/raw.xyz"), b"1234567");
        write(&parent.join("2025/01/05/Photos/p.jpg"), b"z");
        // Leap day is valid in 2024.
        write(&parent.join("2024/02/29/Photos/leap.jpg"), b"leap");
        // Noise that must be ignored.
        write(&parent.join("readme.md"), b"loose");
        write(&parent.join("notes/2026/12/21/Фото/x.jpg"), b"nope");
        write(&parent.join("2026/13/01/Фото/x.jpg"), b"nope");
        write(&parent.join("2026/12/32/Фото/x.jpg"), b"nope");
        write(&parent.join("2025/02/29/Фото/x.jpg"), b"nope");
        write(&parent.join("2026/1/05/Фото/x.jpg"), b"nope");
        write(&parent.join("2026/12/21/Фото/Thumbs.db"), b"metadata");

        let tree = scan_overview(&parent).expect("scan");
        let years: Vec<u32> = tree.years.iter().map(|year| year.year).collect();
        assert_eq!(years, vec![2026, 2025, 2024]);

        let y2026 = &tree.years[0];
        let months: Vec<u32> = y2026.months.iter().map(|month| month.month).collect();
        assert_eq!(months, vec![12, 11]);
        let dec = &y2026.months[0];
        assert_eq!(dec.days.len(), 1);
        let day = &dec.days[0];
        assert_eq!(day.day, 21);
        // a.jpg, b.png, note.txt, project folder, Thumbs.db (hidden files are
        // still shown: the overview is a read-only file browser).
        assert_eq!(day.item_count, 5);
        assert_eq!(day.total_size, 3 + 4 + 5 + 10 + 2 + 8);
        assert_eq!(dec.item_count, 5);
        assert_eq!(dec.total_size, 32);
        assert_eq!(y2026.item_count, 6);
        assert_eq!(y2026.total_size, 39);
        assert_eq!(tree.item_count, 8);
        assert_eq!(tree.total_size, 39 + 1 + 4);

        let feb2024 = tree.find_day((2024, 2, 29)).expect("leap day is present");
        assert_eq!(feb2024.item_count, 1);
        assert!(tree.find_day((2025, 2, 29)).is_none());
        assert!(tree.find_day((2026, 13, 1)).is_none());
    }

    #[test]
    fn scan_of_parent_without_dated_folders_is_empty() {
        let base = tempfile::tempdir().expect("tempdir");
        fs::write(base.path().join("a.txt"), b"x").expect("write");
        fs::create_dir_all(base.path().join("random/2026")).expect("mkdir");
        let tree = scan_overview(base.path()).expect("scan");
        assert!(tree.years.is_empty());
        assert_eq!(tree.item_count, 0);
        assert_eq!(tree.total_size, 0);
        assert_eq!(tree.newest_day(), None);
    }

    #[test]
    fn scan_missing_parent_returns_io_error() {
        let base = tempfile::tempdir().expect("tempdir");
        let err = scan_overview(&base.path().join("missing")).expect_err("must fail");
        assert!(matches!(err, CoreError::Io(_)));
    }

    #[test]
    fn load_day_lists_files_and_folders_with_types_and_sizes() {
        let base = tempfile::tempdir().expect("tempdir");
        let day = base.path().join("2026/12/21");
        write(&day.join("Фото/photo.jpg"), b"1234");
        write(&day.join("Photos/second.PNG"), b"12");
        write(&day.join("Папки/Project/a.txt"), b"abc");
        write(&day.join("Папки/Project/sub/b.txt"), b"defg");
        fs::create_dir_all(day.join("Folders/Empty")).expect("mkdir");
        write(&day.join("Неизвестная/r.bin"), b"12345");
        write(&day.join("note.txt"), b"loose");

        let contents = load_day(&day).expect("load");
        let names: Vec<&str> = contents
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(
            names,
            vec![
                "Empty",
                "note.txt",
                "photo.jpg",
                "Project",
                "r.bin",
                "second.PNG"
            ]
        );

        let find = |name: &str| {
            contents
                .entries
                .iter()
                .find(|entry| entry.name == name)
                .unwrap_or_else(|| panic!("missing entry {name}"))
        };
        // Files inside non-folders type folders keep the folder's type,
        // regardless of the folder language (RU or EN).
        assert_eq!(find("photo.jpg").file_type, FileType::Photo);
        assert_eq!(find("second.PNG").file_type, FileType::Photo);
        assert_eq!(find("note.txt").file_type, FileType::Documents);
        assert_eq!(find("r.bin").file_type, FileType::Other);
        assert_eq!(find("photo.jpg").size, 4);

        let project = find("Project");
        assert!(project.is_dir);
        assert_eq!(project.file_type, FileType::Folders);
        assert_eq!(project.size, 3 + 4);
        let empty = find("Empty");
        assert!(empty.is_dir);
        assert_eq!(empty.file_type, FileType::Folders);
        assert_eq!(empty.size, 0);
        assert!(empty.modified.is_some());

        // Loose file in the day directory is classified by its name.
        assert_eq!(find("note.txt").file_type, FileType::Documents);
        assert!(!find("note.txt").is_dir);

        let counts = contents.type_counts();
        assert_eq!(
            counts,
            vec![
                (FileType::Photo, 2),
                (FileType::Documents, 1),
                (FileType::Other, 1),
                (FileType::Folders, 2),
            ]
        );
        assert!(contents.has_type(FileType::Folders));
        assert!(!contents.has_type(FileType::Video));
        assert_eq!(contents.total_size, 4 + 2 + 7 + 5 + 5);
    }

    #[test]
    fn load_day_missing_directory_returns_io_error() {
        let base = tempfile::tempdir().expect("tempdir");
        let err = load_day(&base.path().join("missing")).expect_err("must fail");
        assert!(matches!(err, CoreError::Io(_)));
    }

    #[test]
    fn tree_helpers_find_days_and_pick_newest() {
        let base = tempfile::tempdir().expect("tempdir");
        let parent = base.path().join("Downloads");
        for day in ["2026/12/21", "2026/12/05", "2026/11/30", "2025/01/05"] {
            write(&parent.join(day).join("Прочее/x.bin"), b"1");
        }
        let tree = scan_overview(&parent).expect("scan");
        assert_eq!(tree.newest_day(), Some((2026, 12, 21)));
        assert_eq!(tree.newest_day_in_year(2026), Some((2026, 12, 21)));
        assert_eq!(tree.newest_day_in_year(2025), Some((2025, 1, 5)));
        assert_eq!(tree.newest_day_in_month(2026, 12), Some((2026, 12, 21)));
        assert_eq!(tree.newest_day_in_month(2026, 11), Some((2026, 11, 30)));
        assert_eq!(tree.newest_day_in_month(2026, 10), None);
        assert_eq!(tree.newest_day_in_year(2020), None);
        let day = tree.find_day((2026, 12, 21)).expect("day");
        assert!(day.path.ends_with("2026/12/21"));
    }

    #[test]
    fn type_folder_names_are_recognized_in_both_languages() {
        assert_eq!(type_folder_file_type("Папки"), Some(FileType::Folders));
        assert_eq!(type_folder_file_type("folders"), Some(FileType::Folders));
        assert_eq!(
            type_folder_file_type("Текстовые документы"),
            Some(FileType::Documents)
        );
        assert_eq!(
            type_folder_file_type("Documents"),
            Some(FileType::Documents)
        );
        assert_eq!(type_folder_file_type("3d"), Some(FileType::ThreeD));
        assert_eq!(type_folder_file_type("Unknown"), None);
    }

    #[test]
    fn date_validation_handles_month_lengths_and_leap_years() {
        assert!(valid_date(2024, 2, 29));
        assert!(!valid_date(2025, 2, 29));
        assert!(valid_date(2000, 2, 29));
        assert!(!valid_date(1900, 2, 29));
        assert!(valid_date(2026, 4, 30));
        assert!(!valid_date(2026, 4, 31));
        assert_eq!(parse_year("2026"), Some(2026));
        assert_eq!(parse_year("0000"), None);
        assert_eq!(parse_year("26"), None);
        assert_eq!(parse_month("00"), None);
        assert_eq!(parse_month("12"), Some(12));
        assert_eq!(parse_day("00"), None);
        assert_eq!(parse_day("31"), Some(31));
    }
}
