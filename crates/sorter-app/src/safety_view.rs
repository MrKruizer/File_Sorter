//! Pure safety helpers for the UI (T-027): informational warning when the
//! selected folder is outside the current user's profile.

use std::path::{Path, PathBuf};

/// Current user's home/profile directory, if known.
pub fn user_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let value = std::env::var_os("USERPROFILE");
    #[cfg(not(windows))]
    let value = std::env::var_os("HOME");
    value.filter(|value| !value.is_empty()).map(PathBuf::from)
}

/// True when `path` is not equal to or inside `home`.
///
/// With no known `home` the function returns false (no warning can be
/// justified). Path separators are normalized and Windows comparison ignores
/// case.
pub fn is_outside_profile(path: &Path, home: Option<&Path>) -> bool {
    let Some(home) = home else {
        return false;
    };
    let target = normalized_key(path);
    let home = normalized_key(home);
    if target.is_empty() || home.is_empty() {
        return false;
    }
    let home = home.trim_end_matches('/');
    if home.is_empty() {
        // Root home directory contains every absolute path.
        return false;
    }
    !(target == home
        || target
            .strip_prefix(home)
            .is_some_and(|rest| rest.starts_with('/')))
}

fn normalized_key(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = text.trim_end_matches('/');
    if sorter_core::paths::is_case_insensitive_fs() {
        text.to_lowercase()
    } else {
        text.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_folders_outside_the_user_profile() {
        let home = Path::new(r"C:\Users\Alice");
        assert!(!is_outside_profile(
            Path::new(r"C:\Users\Alice"),
            Some(home)
        ));
        assert!(!is_outside_profile(
            Path::new(r"C:\Users\Alice\Downloads"),
            Some(home)
        ));
        assert!(is_outside_profile(
            Path::new(r"C:\Users\Alice2\Downloads"),
            Some(home)
        ));
        assert!(is_outside_profile(Path::new(r"D:\Downloads"), Some(home)));
        assert!(is_outside_profile(
            Path::new(r"C:\Users\Bob\Documents"),
            Some(home)
        ));
        assert!(!is_outside_profile(Path::new(r"D:\Downloads"), None));
    }

    #[cfg(windows)]
    #[test]
    fn windows_comparison_ignores_case_and_slashes() {
        let home = Path::new(r"C:\Users\Alice");
        assert!(!is_outside_profile(
            Path::new("c:/users/alice/Downloads"),
            Some(home)
        ));
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_comparison_is_case_sensitive() {
        let home = Path::new("/home/alice");
        assert!(!is_outside_profile(
            Path::new("/home/alice/work"),
            Some(home)
        ));
        assert!(is_outside_profile(
            Path::new("/home/Alice/work"),
            Some(home)
        ));
        assert!(is_outside_profile(Path::new("/mnt/data"), Some(home)));
    }
}
