use std::path::{Component, Path, PathBuf};

use directories::ProjectDirs;

pub const APP_DIR_NAME: &str = "Sorter";
pub const PORTABLE_MARKER: &str = "sorter.portable";
pub const PORTABLE_DATA_DIR: &str = "sorter-data";

/// Locations of all persistent files owned by the application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataPaths {
    pub root: PathBuf,
}

impl DataPaths {
    /// Explicit root (used by tests and by the portable mode).
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Resolves the data root for the current process.
    ///
    /// Portable mode is enabled when `portable_flag` is true or a
    /// `sorter.portable` marker file exists next to the executable.
    pub fn resolve(portable_flag: bool) -> Self {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        let portable = portable_flag
            || exe_dir
                .as_ref()
                .is_some_and(|dir| dir.join(PORTABLE_MARKER).exists());
        if portable {
            let base = exe_dir.unwrap_or_else(|| PathBuf::from("."));
            return Self::at(base.join(PORTABLE_DATA_DIR));
        }
        let root = ProjectDirs::from("", "", APP_DIR_NAME)
            .map(|dirs| dirs.data_dir().to_path_buf())
            .unwrap_or_else(|| PathBuf::from(PORTABLE_DATA_DIR));
        Self::at(root)
    }

    pub fn config_file(&self) -> PathBuf {
        self.root.join("config.json")
    }

    pub fn journal_dir(&self) -> PathBuf {
        self.root.join("journal")
    }

    pub fn indexes_dir(&self) -> PathBuf {
        self.root.join("indexes")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.root.join("backups")
    }

    pub fn lock_file(&self) -> PathBuf {
        self.root.join("sorter.lock")
    }

    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.root)?;
        std::fs::create_dir_all(self.journal_dir())?;
        std::fs::create_dir_all(self.indexes_dir())?;
        std::fs::create_dir_all(self.logs_dir())?;
        std::fs::create_dir_all(self.backups_dir())?;
        Ok(())
    }
}

/// True when path comparisons should ignore ASCII/Unicode case (Windows).
pub fn is_case_insensitive_fs() -> bool {
    cfg!(windows)
}

/// Normalizes a path to an absolute, canonical (when it exists) path without
/// the Windows `\\?\` verbatim prefix.
pub fn normalize_path(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(path),
            Err(_) => path.to_path_buf(),
        }
    };
    let canonical = dunce::canonicalize(&absolute)
        .or_else(|_| std::fs::canonicalize(&absolute))
        .unwrap_or_else(|_| lexical_clean(&absolute));
    strip_verbatim(&canonical)
}

/// Stable key for per-folder settings: normalized path with `/` separators,
/// lowercased on case-insensitive file systems.
pub fn path_key(path: &Path) -> String {
    let normalized = normalize_path(path).to_string_lossy().replace('\\', "/");
    if is_case_insensitive_fs() {
        normalized.to_lowercase()
    } else {
        normalized
    }
}

fn lexical_clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(windows)]
fn strip_verbatim(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

#[cfg(not(windows))]
fn strip_verbatim(path: &Path) -> PathBuf {
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_paths_layout() {
        let paths = DataPaths::at("/tmp/sorter-test");
        assert_eq!(
            paths.config_file(),
            PathBuf::from("/tmp/sorter-test/config.json")
        );
        assert_eq!(
            paths.journal_dir(),
            PathBuf::from("/tmp/sorter-test/journal")
        );
        assert_eq!(
            paths.indexes_dir(),
            PathBuf::from("/tmp/sorter-test/indexes")
        );
        assert_eq!(paths.logs_dir(), PathBuf::from("/tmp/sorter-test/logs"));
        assert_eq!(
            paths.backups_dir(),
            PathBuf::from("/tmp/sorter-test/backups")
        );
        assert_eq!(
            paths.lock_file(),
            PathBuf::from("/tmp/sorter-test/sorter.lock")
        );
    }

    #[test]
    fn ensure_dirs_creates_all_directories() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = DataPaths::at(dir.path().join("data"));
        paths.ensure_dirs().expect("ensure dirs");
        for path in [
            paths.root.clone(),
            paths.journal_dir(),
            paths.indexes_dir(),
            paths.logs_dir(),
            paths.backups_dir(),
        ] {
            assert!(path.is_dir(), "missing directory {}", path.display());
        }
    }

    #[test]
    fn normalize_existing_and_missing_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        let existing = normalize_path(dir.path());
        assert_eq!(
            existing,
            dunce::canonicalize(dir.path()).expect("canonical")
        );
        assert!(!existing.to_string_lossy().starts_with(r"\\?\"));

        let missing = dir.path().join("new-folder").join("..").join("other");
        let normalized = normalize_path(&missing);
        assert_eq!(normalized, existing.join("other"));
    }

    #[test]
    fn path_key_is_stable_for_same_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = path_key(dir.path());
        let b = path_key(&dir.path().join("."));
        assert_eq!(a, b);
        assert!(!a.contains('\\'));
    }

    #[cfg(windows)]
    #[test]
    fn path_key_is_case_insensitive_on_windows() {
        assert_eq!(
            path_key(Path::new(r"C:\Temp\Folder")),
            path_key(Path::new(r"c:\temp\folder"))
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn path_key_is_case_sensitive_on_unix() {
        assert_ne!(
            path_key(Path::new("/tmp/Folder")),
            path_key(Path::new("/tmp/folder"))
        );
    }
}
