use std::collections::HashMap;

const TEMP_SUFFIXES: &[&str] = &[
    ".part",
    ".crdownload",
    ".download",
    ".opdownload",
    ".tmp",
    ".temp",
];

/// Returns true for names that are considered temporary/lock files.
pub fn is_temp_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    if lower.starts_with("~$") && name.len() > 2 {
        return true;
    }
    if lower.starts_with(".~lock.") && lower.ends_with('#') && lower.len() > ".~lock.#".len() {
        return true;
    }
    TEMP_SUFFIXES
        .iter()
        .any(|suffix| lower.ends_with(suffix) && lower.len() > suffix.len())
}

/// Returns the name of the permanent file this temporary file belongs to, if recognizable.
///
/// Chains of temporary names are rejected (`foo.part.tmp` -> `foo.part` is itself temporary).
pub fn primary_candidate(temp_name: &str) -> Option<String> {
    let lower = temp_name.to_lowercase();
    let candidate = if let Some(rest) = temp_name.strip_prefix("~$") {
        Some(rest.to_owned())
    } else if lower.starts_with(".~lock.") && lower.ends_with('#') {
        let start = ".~lock.".len();
        let end = temp_name.len().checked_sub(1)?;
        (end > start).then(|| temp_name[start..end].to_owned())
    } else {
        TEMP_SUFFIXES.iter().find_map(|suffix| {
            if lower.ends_with(suffix) && temp_name.len() > suffix.len() {
                Some(temp_name[..temp_name.len() - suffix.len()].to_owned())
            } else {
                None
            }
        })
    }?;
    if candidate.is_empty() || is_temp_name(&candidate) {
        None
    } else {
        Some(candidate)
    }
}

/// Case-sensitive or case-insensitive lookup of names in one directory.
#[derive(Debug, Clone)]
pub struct NameIndex {
    case_insensitive: bool,
    map: HashMap<String, String>,
}

impl NameIndex {
    pub fn new<I>(names: I, case_insensitive: bool) -> Self
    where
        I: IntoIterator<Item = String>,
    {
        let map = names
            .into_iter()
            .map(|name| {
                let key = if case_insensitive {
                    name.to_lowercase()
                } else {
                    name.clone()
                };
                (key, name)
            })
            .collect();
        Self {
            case_insensitive,
            map,
        }
    }

    fn key(&self, name: &str) -> String {
        if self.case_insensitive {
            name.to_lowercase()
        } else {
            name.to_owned()
        }
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.map.get(&self.key(name)).map(String::as_str)
    }
}

/// Resolves a temporary file name to the actual permanent file name in the same directory.
pub fn resolve_temp_pair(temp_name: &str, index: &NameIndex) -> Option<String> {
    let candidate = primary_candidate(temp_name)?;
    index.get(&candidate).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str], case_insensitive: bool) -> NameIndex {
        NameIndex::new(list.iter().map(|s| (*s).to_owned()), case_insensitive)
    }

    #[test]
    fn recognizes_temp_names() {
        for name in [
            "~$Report.docx",
            ".~lock.Sheet.xlsx#",
            "movie.mp4.part",
            "archive.zip.crdownload",
            "file.download",
            "file.opdownload",
            "file.txt.tmp",
            "file.temp",
        ] {
            assert!(is_temp_name(name), "{name} should be temporary");
        }
        for name in [
            "report.docx",
            ".gitignore",
            "~$",
            ".~lock.#",
            "file.tmp.txt",
            "temp",
        ] {
            assert!(!is_temp_name(name), "{name} should not be temporary");
        }
    }

    #[test]
    fn extracts_primary_candidates() {
        assert_eq!(
            primary_candidate("~$Report.docx").as_deref(),
            Some("Report.docx")
        );
        assert_eq!(
            primary_candidate(".~lock.Sheet.xlsx#").as_deref(),
            Some("Sheet.xlsx")
        );
        assert_eq!(
            primary_candidate("movie.mp4.part").as_deref(),
            Some("movie.mp4")
        );
        assert_eq!(
            primary_candidate("archive.zip.crdownload").as_deref(),
            Some("archive.zip")
        );
        assert_eq!(
            primary_candidate("file.txt.tmp").as_deref(),
            Some("file.txt")
        );
        assert_eq!(primary_candidate("file.tmp").as_deref(), Some("file"));
        assert_eq!(primary_candidate("~$").as_deref(), None);
        assert_eq!(primary_candidate(".~lock.#").as_deref(), None);
        assert_eq!(
            primary_candidate("foo.part.tmp").as_deref(),
            None,
            "no temp chains"
        );
        assert_eq!(primary_candidate("report.docx").as_deref(), None);
    }

    #[test]
    fn resolves_only_existing_primary() {
        let index = names(&["Report.docx", "Sheet.xlsx", "movie.mp4"], true);
        assert_eq!(
            resolve_temp_pair("~$Report.docx", &index).as_deref(),
            Some("Report.docx")
        );
        assert_eq!(
            resolve_temp_pair(".~lock.Sheet.xlsx#", &index).as_deref(),
            Some("Sheet.xlsx")
        );
        assert_eq!(
            resolve_temp_pair("movie.mp4.part", &index).as_deref(),
            Some("movie.mp4")
        );
        assert_eq!(resolve_temp_pair("orphan.tmp", &index), None);
    }

    #[test]
    fn case_sensitivity_is_configurable() {
        let insensitive = names(&["Report.DOCX"], true);
        assert_eq!(
            resolve_temp_pair("~$report.docx", &insensitive).as_deref(),
            Some("Report.DOCX")
        );
        let sensitive = names(&["Report.DOCX"], false);
        assert_eq!(resolve_temp_pair("~$report.docx", &sensitive), None);
        assert_eq!(
            resolve_temp_pair("~$Report.DOCX", &sensitive).as_deref(),
            Some("Report.DOCX")
        );
    }
}
