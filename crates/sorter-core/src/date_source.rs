use std::fs::{File, Metadata};
use std::io::BufReader;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Local, NaiveDate};
use exif::{In, Reader, Tag, Value};

use crate::config::DateSource;

/// Date resolved for a file or folder, including whether a fallback was used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedDate {
    pub date: NaiveDate,
    pub used: DateSource,
    pub fallback: bool,
}

fn local_date(time: SystemTime) -> NaiveDate {
    let dt: DateTime<Local> = time.into();
    dt.date_naive()
}

fn modified_date(meta: &Metadata) -> NaiveDate {
    local_date(meta.modified().unwrap_or(UNIX_EPOCH))
}

/// Folder date is always the local date of the folder's last modification.
pub fn resolve_folder_date(meta: &Metadata) -> NaiveDate {
    modified_date(meta)
}

/// Resolves the date for a file according to `requested`.
///
/// `created`/`accessed` unsupported by the file system and missing/invalid EXIF
/// fall back to `modified` with `fallback = true`.
pub fn resolve_file_date(path: &Path, meta: &Metadata, requested: DateSource) -> ResolvedDate {
    let modified = modified_date(meta);
    match requested {
        DateSource::Modified => ResolvedDate {
            date: modified,
            used: DateSource::Modified,
            fallback: false,
        },
        DateSource::Created => match meta.created() {
            Ok(time) => ResolvedDate {
                date: local_date(time),
                used: DateSource::Created,
                fallback: false,
            },
            Err(_) => ResolvedDate {
                date: modified,
                used: DateSource::Modified,
                fallback: true,
            },
        },
        DateSource::Accessed => match meta.accessed() {
            Ok(time) => ResolvedDate {
                date: local_date(time),
                used: DateSource::Accessed,
                fallback: false,
            },
            Err(_) => ResolvedDate {
                date: modified,
                used: DateSource::Modified,
                fallback: true,
            },
        },
        DateSource::Exif => match exif_date(path) {
            Some(date) => ResolvedDate {
                date,
                used: DateSource::Exif,
                fallback: false,
            },
            None => ResolvedDate {
                date: modified,
                used: DateSource::Modified,
                fallback: true,
            },
        },
    }
}

fn exif_date(path: &Path) -> Option<NaiveDate> {
    let file = File::open(path).ok()?;
    let mut reader = BufReader::new(file);
    let exif = Reader::new().read_from_container(&mut reader).ok()?;
    for tag in [Tag::DateTimeOriginal, Tag::DateTimeDigitized, Tag::DateTime] {
        let Some(field) = exif.get_field(tag, In::PRIMARY) else {
            continue;
        };
        if let Value::Ascii(values) = &field.value {
            if let Some(bytes) = values.first() {
                if let Ok(text) = std::str::from_utf8(bytes) {
                    let text = text.trim().trim_end_matches('\0').trim();
                    if let Ok(date) = NaiveDate::parse_from_str(text, "%Y:%m:%d %H:%M:%S") {
                        return Some(date);
                    }
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    #![allow(deprecated)]

    use super::*;
    use std::fs;
    use std::time::Duration;

    fn expected_local_date(unix_seconds: u64) -> NaiveDate {
        let time = UNIX_EPOCH + Duration::from_secs(unix_seconds);
        local_date(time)
    }

    #[test]
    fn modified_date_is_used_by_default() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("a.txt");
        fs::write(&file, b"hello").expect("write");
        let unix_seconds = 1_600_000_000;
        let time = UNIX_EPOCH + Duration::from_secs(unix_seconds);
        filetime::set_file_mtime(&file, filetime::FileTime::from_system_time(time))
            .expect("set mtime");
        let meta = fs::metadata(&file).expect("meta");
        let resolved = resolve_file_date(&file, &meta, DateSource::Modified);
        assert_eq!(resolved.date, expected_local_date(unix_seconds));
        assert_eq!(resolved.used, DateSource::Modified);
        assert!(!resolved.fallback);
    }

    #[test]
    fn exif_falls_back_to_modified_for_non_image() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("note.txt");
        fs::write(&file, b"not an image").expect("write");
        let meta = fs::metadata(&file).expect("meta");
        let resolved = resolve_file_date(&file, &meta, DateSource::Exif);
        assert_eq!(resolved.used, DateSource::Modified);
        assert!(resolved.fallback);
    }

    #[test]
    fn created_and_accessed_return_a_date() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("a.txt");
        fs::write(&file, b"hello").expect("write");
        let meta = fs::metadata(&file).expect("meta");
        let created = resolve_file_date(&file, &meta, DateSource::Created);
        assert!(!created.fallback || created.used == DateSource::Modified);
        let accessed = resolve_file_date(&file, &meta, DateSource::Accessed);
        assert!(!accessed.fallback || accessed.used == DateSource::Modified);
    }

    #[test]
    fn folder_date_uses_modified() {
        let dir = tempfile::tempdir().expect("tempdir");
        let folder = dir.path().join("sub");
        fs::create_dir(&folder).expect("mkdir");
        let unix_seconds = 1_650_000_000;
        let time = UNIX_EPOCH + Duration::from_secs(unix_seconds);
        filetime::set_file_mtime(&folder, filetime::FileTime::from_system_time(time))
            .expect("set mtime");
        let meta = fs::metadata(&folder).expect("meta");
        assert_eq!(
            resolve_folder_date(&meta),
            expected_local_date(unix_seconds)
        );
    }
}
