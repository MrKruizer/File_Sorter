use std::fs;
use std::path::{Path, PathBuf};

use crate::paths::normalize_path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathBlockKind {
    WindowsDir,
    ProgramFiles,
    ProgramData,
    AppData,
    DriveRoot,
    UserProfile,
    SystemName,
    AppDataDir,
    RootDir,
    HomeDir,
    SystemDir,
}

impl PathBlockKind {
    pub fn code(self) -> &'static str {
        match self {
            Self::WindowsDir => "windows_dir",
            Self::ProgramFiles => "program_files",
            Self::ProgramData => "program_data",
            Self::AppData => "app_data",
            Self::DriveRoot => "drive_root",
            Self::UserProfile => "user_profile",
            Self::SystemName => "system_name",
            Self::AppDataDir => "sorter_data_dir",
            Self::RootDir => "root_dir",
            Self::HomeDir => "home_dir",
            Self::SystemDir => "system_dir",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathBlock {
    pub kind: PathBlockKind,
    pub path: PathBuf,
}

impl PathBlock {
    pub fn reason(&self) -> &'static str {
        self.kind.code()
    }
}

/// Blocks system and otherwise dangerous parent folders.
#[derive(Debug, Clone, Default)]
pub struct PathGuard {
    app_data_dir: Option<PathBuf>,
}

impl PathGuard {
    pub fn new(app_data_dir: impl Into<PathBuf>) -> Self {
        let path = app_data_dir.into();
        Self {
            app_data_dir: Some(normalize_path(&path)),
        }
    }

    pub fn without_app_data() -> Self {
        Self { app_data_dir: None }
    }

    /// Checks that `path` may be used as a sorting parent.
    ///
    /// All blocked locations are blocked unconditionally. In particular
    /// Program Files / Program Files (x86) can never be allowed.
    pub fn check(&self, path: &Path) -> Result<(), PathBlock> {
        let target = normalize_path(path);

        #[cfg(windows)]
        {
            self.check_windows(&target)?;
        }
        #[cfg(unix)]
        {
            self.check_unix(&target)?;
        }

        if let Some(app_data) = &self.app_data_dir {
            if is_under_or_eq(&target, app_data) || is_under_or_eq(app_data, &target) {
                return Err(PathBlock {
                    kind: PathBlockKind::AppDataDir,
                    path: target,
                });
            }
        }
        Ok(())
    }

    #[cfg(windows)]
    fn check_windows(&self, target: &Path) -> Result<(), PathBlock> {
        let block = |kind: PathBlockKind| PathBlock {
            kind,
            path: target.to_path_buf(),
        };

        if let Some(root) = env_path("SystemRoot").or_else(|| env_path("WINDIR")) {
            if is_under_or_eq(target, &root) {
                return Err(block(PathBlockKind::WindowsDir));
            }
        }

        if let Some(root) = env_path("ProgramData") {
            if is_under_or_eq(target, &root) {
                return Err(block(PathBlockKind::ProgramData));
            }
        }

        for var in ["APPDATA", "LOCALAPPDATA"] {
            if let Some(root) = env_path(var) {
                if is_under_or_eq(target, &root) {
                    return Err(block(PathBlockKind::AppData));
                }
            }
        }
        if let Some(profile) = env_path("USERPROFILE") {
            if is_under_or_eq(target, &profile.join("AppData")) {
                return Err(block(PathBlockKind::AppData));
            }
        }

        if is_drive_root(target) {
            return Err(block(PathBlockKind::DriveRoot));
        }

        if let Some(profile) = env_path("USERPROFILE") {
            if same_path(target, &profile) {
                return Err(block(PathBlockKind::UserProfile));
            }
        }
        let users_root = env_path("SystemDrive")
            .unwrap_or_else(|| PathBuf::from(r"C:\"))
            .join("Users");
        if same_path(target, &users_root) {
            return Err(block(PathBlockKind::UserProfile));
        }

        const SYSTEM_NAMES: &[&str] = &[
            "$recycle.bin",
            "system volume information",
            "recovery",
            "boot",
            "efi",
            "perflogs",
        ];
        if target.components().any(|component| {
            let text = component.as_os_str().to_string_lossy().to_lowercase();
            SYSTEM_NAMES.contains(&text.as_str())
        }) {
            return Err(block(PathBlockKind::SystemName));
        }

        if is_program_files(target) {
            return Err(block(PathBlockKind::ProgramFiles));
        }
        Ok(())
    }

    #[cfg(unix)]
    fn check_unix(&self, target: &Path) -> Result<(), PathBlock> {
        let block = |kind: PathBlockKind| PathBlock {
            kind,
            path: target.to_path_buf(),
        };
        if same_path(target, Path::new("/")) {
            return Err(block(PathBlockKind::RootDir));
        }
        if same_path(target, Path::new("/home")) {
            return Err(block(PathBlockKind::HomeDir));
        }
        const SYSTEM_ROOTS: &[&str] = &[
            "/bin",
            "/sbin",
            "/usr",
            "/etc",
            "/var",
            "/boot",
            "/dev",
            "/proc",
            "/sys",
            "/run",
            "/lib",
            "/lib32",
            "/lib64",
            "/libx32",
            "/root",
            "/lost+found",
            "/snap",
            "/opt",
        ];
        for root in SYSTEM_ROOTS {
            if is_under_or_eq(target, Path::new(root)) {
                return Err(block(PathBlockKind::SystemDir));
            }
        }
        Ok(())
    }
}

/// Roots of the Windows Program Files directories (empty on other platforms).
///
/// Includes the environment roots (`ProgramFiles`, `ProgramFiles(x86)`,
/// `ProgramW6432`) and the conventional `%SystemDrive%\Program Files` /
/// `%SystemDrive%\Program Files (x86)` fallbacks.
pub fn program_files_roots() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let mut roots: Vec<PathBuf> = Vec::new();
        for var in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
            if let Some(root) = env_path(var) {
                push_unique_root(&mut roots, root);
            }
        }
        let system_drive = env_path("SystemDrive").unwrap_or_else(|| PathBuf::from(r"C:\"));
        for name in ["Program Files", "Program Files (x86)"] {
            push_unique_root(&mut roots, normalize_path(&system_drive.join(name)));
        }
        roots
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

#[cfg(windows)]
fn push_unique_root(roots: &mut Vec<PathBuf>, root: PathBuf) {
    if !roots.iter().any(|existing| same_path(existing, &root)) {
        roots.push(root);
    }
}

/// True when `path` is a Program Files root or inside one (Windows only).
///
/// Such folders contain installed programs, services and PATH targets, so
/// Sorter never allows sorting them.
pub fn is_program_files(path: &Path) -> bool {
    #[cfg(windows)]
    {
        let target = normalize_path(path);
        program_files_roots()
            .iter()
            .any(|root| is_under_or_eq(&target, root))
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

/// Clean PATH entries of the current process: trimmed, unquoted, non-empty,
/// deduplicated (case-insensitively on Windows). Existence is not checked.
pub fn current_path_entries() -> Vec<PathBuf> {
    let Some(path_var) = std::env::var_os("PATH") else {
        return Vec::new();
    };
    path_entries_from(std::env::split_paths(&path_var))
}

/// Pure helper for cleaning raw PATH entries (see [`current_path_entries`]).
pub fn path_entries_from<I>(entries: I) -> Vec<PathBuf>
where
    I: IntoIterator<Item = PathBuf>,
{
    let mut cleaned: Vec<PathBuf> = Vec::new();
    for raw in entries {
        let text = raw.to_string_lossy();
        let trimmed = text.trim().trim_matches('"').trim();
        if trimmed.is_empty() {
            continue;
        }
        let entry = PathBuf::from(trimmed);
        if cleaned
            .iter()
            .any(|existing| same_or_case(existing, &entry))
        {
            continue;
        }
        cleaned.push(entry);
    }
    cleaned
}

/// Direct children of `parent` that must not be moved because they are, or
/// contain, entries from `PATH`.
///
/// - A `PATH` entry strictly inside `parent` protects the direct child of
///   `parent` that contains it: sorting `C:\Tools` with `C:\Tools\bin\sub` in
///   `PATH` protects `C:\Tools\bin`, while the rest of `C:\Tools` is sortable.
/// - A `PATH` entry equal to `parent` protects all direct files of `parent`
///   (they are looked up by name via `PATH`); subfolders remain sortable unless
///   they are/contain another `PATH` entry.
/// - Entries outside `parent` or ancestors of `parent` do not affect sorting
///   of direct children of `parent`.
pub fn path_protected_children(parent: &Path, path_entries: &[PathBuf]) -> Vec<PathBuf> {
    let parent = normalize_path(parent);
    let parent_components: Vec<String> = parent.components().map(normalized_component).collect();
    let mut protected: Vec<PathBuf> = Vec::new();
    for raw in path_entries {
        let text = raw.to_string_lossy();
        let trimmed = text.trim().trim_matches('"').trim();
        if trimmed.is_empty() {
            continue;
        }
        let entry = normalize_path(Path::new(trimmed));
        let entry_components: Vec<String> = entry.components().map(normalized_component).collect();
        if entry_components == parent_components {
            if let Ok(read_dir) = fs::read_dir(&parent) {
                for child in read_dir.flatten() {
                    if child.path().is_file() {
                        push_protected(&mut protected, child.path());
                    }
                }
            }
            continue;
        }
        if entry_components.len() > parent_components.len()
            && entry_components[..parent_components.len()] == parent_components[..]
        {
            if let Some(component) = entry.components().nth(parent_components.len()) {
                let child = parent.join(component.as_os_str());
                push_protected(&mut protected, child);
            }
        }
    }
    protected
}

fn push_protected(protected: &mut Vec<PathBuf>, path: PathBuf) {
    if !protected.iter().any(|existing| same_path(existing, &path)) {
        protected.push(path);
    }
}

/// Missing directories in the current `PATH` (any location, not only Program Files).
///
/// A previous Sorter version could have moved files/folders that were listed in
/// `PATH`; missing PATH directories are reported in the UI as a warning. The
/// environment is never modified.
pub fn missing_path_entries() -> Vec<PathBuf> {
    missing_path_entries_from(current_path_entries())
}

/// Pure helper for [`missing_path_entries`].
///
/// `entries` are raw PATH entries (possibly quoted or with surrounding spaces).
/// Non-existing directories are returned; duplicates are removed (case-insensitive
/// on Windows).
pub fn missing_path_entries_from<I>(entries: I) -> Vec<PathBuf>
where
    I: IntoIterator<Item = PathBuf>,
{
    path_entries_from(entries)
        .into_iter()
        .filter(|entry| !entry.is_dir())
        .collect()
}

fn same_or_case(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        same_path(a, b)
    } else {
        a == b
    }
}

#[cfg(windows)]
fn env_path(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .map(|path| normalize_path(&path))
}

#[cfg(windows)]
fn is_drive_root(path: &Path) -> bool {
    path.components().count() <= 2
}

fn normalized_component(component: std::path::Component<'_>) -> String {
    let text = component.as_os_str().to_string_lossy().into_owned();
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

/// Compares two paths component-wise (case-insensitive on Windows).
pub fn same_path(a: &Path, b: &Path) -> bool {
    let a: Vec<String> = a.components().map(normalized_component).collect();
    let b: Vec<String> = b.components().map(normalized_component).collect();
    a == b
}

fn is_under_or_eq(path: &Path, root: &Path) -> bool {
    let path: Vec<String> = path.components().map(normalized_component).collect();
    let root: Vec<String> = root.components().map(normalized_component).collect();
    path.len() >= root.len() && path[..root.len()] == root[..]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Temp directory outside `%LOCALAPPDATA%` (default temp dir is under AppData on Windows).
    fn safe_tempdir() -> tempfile::TempDir {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp");
        fs::create_dir_all(&base).expect("create test temp base");
        let base = dunce::canonicalize(&base).expect("canonical test temp base");
        tempfile::Builder::new()
            .prefix("sorter-test-")
            .tempdir_in(&base)
            .expect("tempdir")
    }

    #[test]
    fn allows_regular_temp_folder() {
        let base = safe_tempdir();
        let app_data = base.path().join("appdata");
        let guard = PathGuard::new(&app_data);
        let allowed = base.path().join("Downloads");
        assert!(guard.check(&allowed).is_ok());
    }

    #[test]
    fn blocks_sorter_data_dir_and_its_ancestors_and_children() {
        let base = safe_tempdir();
        let app_data = base.path().join("appdata");
        let guard = PathGuard::new(&app_data);
        let inside = app_data.join("nested");
        let block = guard
            .check(&inside)
            .expect_err("inside app data must be blocked");
        assert_eq!(block.kind, PathBlockKind::AppDataDir);
        let block = guard
            .check(&app_data)
            .expect_err("app data itself must be blocked");
        assert_eq!(block.kind, PathBlockKind::AppDataDir);
        let block = guard
            .check(base.path())
            .expect_err("ancestor of app data must be blocked");
        assert_eq!(block.kind, PathBlockKind::AppDataDir);
    }

    #[cfg(windows)]
    #[test]
    fn windows_system_paths_are_blocked() {
        let base = tempfile::tempdir().expect("tempdir");
        let guard = PathGuard::new(base.path().join("appdata"));

        let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned());
        let windows = Path::new(&system_root);
        let block = guard
            .check(&windows.join("System32"))
            .expect_err("System32 must be blocked");
        assert_eq!(block.kind, PathBlockKind::WindowsDir);
        assert!(
            guard.check(&windows.join("System32")).is_err(),
            "Windows cannot be overridden"
        );

        let drive_root = Path::new(r"C:\");
        let block = guard
            .check(drive_root)
            .expect_err("drive root must be blocked");
        assert_eq!(block.kind, PathBlockKind::DriveRoot);

        let program_data = PathBuf::from(
            std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".to_owned()),
        );
        let block = guard
            .check(&program_data.join("SorterTest"))
            .expect_err("ProgramData is never allowed");
        assert_eq!(block.kind, PathBlockKind::ProgramData);

        // Program Files and Program Files (x86) are always blocked (T-020).
        let program_files = PathBuf::from(
            std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".to_owned()),
        );
        let block = guard
            .check(&program_files)
            .expect_err("Program Files root must be blocked");
        assert_eq!(block.kind, PathBlockKind::ProgramFiles);
        let block = guard
            .check(&program_files.join("SorterTest"))
            .expect_err("Program Files children must be blocked");
        assert_eq!(block.kind, PathBlockKind::ProgramFiles);
        assert!(is_program_files(&program_files.join("SorterTest")));
        assert!(!is_program_files(base.path()));

        if let Some(x86) = env_path("ProgramFiles(x86)") {
            let block = guard
                .check(&x86.join("SorterTest"))
                .expect_err("Program Files (x86) children must be blocked");
            assert_eq!(block.kind, PathBlockKind::ProgramFiles);
            assert!(is_program_files(&x86.join("SorterTest")));
        }

        let profile = PathBuf::from(
            std::env::var("USERPROFILE").unwrap_or_else(|_| r"C:\Users\admin".to_owned()),
        );
        let block = guard
            .check(&profile)
            .expect_err("profile root must be blocked");
        assert_eq!(block.kind, PathBlockKind::UserProfile);
        assert!(
            guard.check(&profile.join("Downloads")).is_ok(),
            "profile subfolders are allowed"
        );

        let users_root =
            Path::new(&std::env::var("SystemDrive").unwrap_or_else(|_| r"C:".to_owned()))
                .join("Users");
        let block = guard
            .check(&users_root)
            .expect_err("C:\\Users must be blocked");
        assert_eq!(block.kind, PathBlockKind::UserProfile);

        let recycle = drive_root.join("$Recycle.Bin");
        let block = guard
            .check(&recycle)
            .expect_err("Recycle Bin must be blocked");
        assert_eq!(block.kind, PathBlockKind::SystemName);
    }

    #[test]
    fn protected_children_cover_nested_and_equal_path_entries() {
        let base = tempfile::tempdir().expect("tempdir");
        let parent = base.path().join("Tools");
        fs::create_dir_all(parent.join("bin").join("sub")).expect("mkdir");
        fs::create_dir_all(parent.join("docs")).expect("mkdir");
        fs::write(parent.join("tool.exe"), b"x").expect("write");
        fs::write(parent.join("readme.txt"), b"x").expect("write");

        // Nested PATH entries protect the first direct child below parent.
        let protected = path_protected_children(
            &parent,
            &[
                parent.join("bin").join("sub"),
                parent.join("bin"),
                parent.join("docs"),
            ],
        );
        assert_eq!(protected.len(), 2, "{protected:?}");
        assert!(protected
            .iter()
            .any(|path| same_path(path, &parent.join("bin"))));
        assert!(protected
            .iter()
            .any(|path| same_path(path, &parent.join("docs"))));
        assert!(!protected
            .iter()
            .any(|path| same_path(path, &parent.join("tool.exe"))));

        // A direct file entry protects that file.
        let protected = path_protected_children(&parent, &[parent.join("tool.exe")]);
        assert_eq!(protected.len(), 1);
        assert!(same_path(&protected[0], &parent.join("tool.exe")));

        // PATH == parent protects direct files, not folders.
        let protected = path_protected_children(&parent, std::slice::from_ref(&parent));
        assert!(protected
            .iter()
            .any(|path| same_path(path, &parent.join("tool.exe"))));
        assert!(protected
            .iter()
            .any(|path| same_path(path, &parent.join("readme.txt"))));
        assert!(!protected
            .iter()
            .any(|path| same_path(path, &parent.join("bin"))));
        assert!(!protected
            .iter()
            .any(|path| same_path(path, &parent.join("docs"))));

        // Ancestor and unrelated entries do not affect parent's children.
        let unrelated = base.path().join("Elsewhere").join("bin");
        let protected = path_protected_children(&parent, &[base.path().to_path_buf(), unrelated]);
        assert!(protected.is_empty());
    }

    #[test]
    fn missing_path_entries_find_any_missing_directory_and_ignore_existing() {
        let base = tempfile::tempdir().expect("tempdir");
        let existing = base.path().join("existing-bin");
        fs::create_dir_all(&existing).expect("mkdir");
        let missing = base.path().join("missing-bin");
        let quoted = format!("\"{}\"", missing.display());
        let entries = vec![
            existing.clone(),
            missing.clone(),
            PathBuf::from(quoted),
            PathBuf::from("   "),
            missing.clone(),
        ];
        let found = missing_path_entries_from(entries);
        assert_eq!(found.len(), 1, "found: {found:?}");
        assert_eq!(found[0], missing);
    }

    #[cfg(windows)]
    #[test]
    fn missing_path_entries_cover_program_files_and_other_locations() {
        let base = tempfile::tempdir().expect("tempdir");
        let program_files_missing = PathBuf::from(
            std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".to_owned()),
        )
        .join("__sorter_missing_test_dir__");
        let other_missing = base.path().join("gone-bin");
        let found =
            missing_path_entries_from(vec![program_files_missing.clone(), other_missing.clone()]);
        assert_eq!(found, vec![program_files_missing, other_missing]);
    }

    #[cfg(unix)]
    #[test]
    fn unix_system_paths_are_blocked() {
        let base = tempfile::tempdir().expect("tempdir");
        let guard = PathGuard::new(base.path().join("appdata"));
        assert_eq!(
            guard.check(Path::new("/")).expect_err("root").kind,
            PathBlockKind::RootDir
        );
        assert_eq!(
            guard.check(Path::new("/home")).expect_err("home").kind,
            PathBlockKind::HomeDir
        );
        for root in ["/etc", "/usr", "/var", "/etc/passwd", "/usr/local/bin"] {
            assert!(
                guard.check(Path::new(root)).is_err(),
                "{root} must be blocked"
            );
        }
        assert!(guard.check(Path::new("/home/someone/Downloads")).is_ok());
        assert!(guard.check(Path::new("/tmp/sorter-test")).is_ok());
        assert!(!is_program_files(Path::new("/usr/bin")));
        assert!(missing_path_entries_from([PathBuf::from("/usr/bin")]).is_empty());
    }
}
