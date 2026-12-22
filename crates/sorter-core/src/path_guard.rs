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
    pub overridable: bool,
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
    /// Program Files is blocked unless `allow_program_files` is true; all other
    /// blocked locations cannot be overridden.
    pub fn check(&self, path: &Path, allow_program_files: bool) -> Result<(), PathBlock> {
        let target = normalize_path(path);

        #[cfg(windows)]
        {
            self.check_windows(&target, allow_program_files)?;
        }
        #[cfg(unix)]
        {
            self.check_unix(&target)?;
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = allow_program_files;
        }

        if let Some(app_data) = &self.app_data_dir {
            if is_under_or_eq(&target, app_data) || is_under_or_eq(app_data, &target) {
                return Err(PathBlock {
                    kind: PathBlockKind::AppDataDir,
                    path: target,
                    overridable: false,
                });
            }
        }
        Ok(())
    }

    #[cfg(windows)]
    fn check_windows(&self, target: &Path, allow_program_files: bool) -> Result<(), PathBlock> {
        let block = |kind: PathBlockKind, overridable: bool| PathBlock {
            kind,
            path: target.to_path_buf(),
            overridable,
        };

        if let Some(root) = env_path("SystemRoot").or_else(|| env_path("WINDIR")) {
            if is_under_or_eq(target, &root) {
                return Err(block(PathBlockKind::WindowsDir, false));
            }
        }

        if let Some(root) = env_path("ProgramData") {
            if is_under_or_eq(target, &root) {
                return Err(block(PathBlockKind::ProgramData, false));
            }
        }

        for var in ["APPDATA", "LOCALAPPDATA"] {
            if let Some(root) = env_path(var) {
                if is_under_or_eq(target, &root) {
                    return Err(block(PathBlockKind::AppData, false));
                }
            }
        }
        if let Some(profile) = env_path("USERPROFILE") {
            if is_under_or_eq(target, &profile.join("AppData")) {
                return Err(block(PathBlockKind::AppData, false));
            }
        }

        if is_drive_root(target) {
            return Err(block(PathBlockKind::DriveRoot, false));
        }

        if let Some(profile) = env_path("USERPROFILE") {
            if same_path(target, &profile) {
                return Err(block(PathBlockKind::UserProfile, false));
            }
        }
        let users_root = env_path("SystemDrive")
            .unwrap_or_else(|| PathBuf::from(r"C:\"))
            .join("Users");
        if same_path(target, &users_root) {
            return Err(block(PathBlockKind::UserProfile, false));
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
            return Err(block(PathBlockKind::SystemName, false));
        }

        if !allow_program_files {
            for var in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
                if let Some(root) = env_path(var) {
                    if is_under_or_eq(target, &root) {
                        return Err(block(PathBlockKind::ProgramFiles, true));
                    }
                }
            }
        }
        Ok(())
    }

    #[cfg(unix)]
    fn check_unix(&self, target: &Path) -> Result<(), PathBlock> {
        let block = |kind: PathBlockKind| PathBlock {
            kind,
            path: target.to_path_buf(),
            overridable: false,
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

fn same_path(a: &Path, b: &Path) -> bool {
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
        assert!(guard.check(&allowed, false).is_ok());
    }

    #[test]
    fn blocks_sorter_data_dir_and_its_ancestors_and_children() {
        let base = safe_tempdir();
        let app_data = base.path().join("appdata");
        let guard = PathGuard::new(&app_data);
        let inside = app_data.join("nested");
        let block = guard
            .check(&inside, false)
            .expect_err("inside app data must be blocked");
        assert_eq!(block.kind, PathBlockKind::AppDataDir);
        let block = guard
            .check(&app_data, false)
            .expect_err("app data itself must be blocked");
        assert_eq!(block.kind, PathBlockKind::AppDataDir);
        let block = guard
            .check(base.path(), false)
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
            .check(&windows.join("System32"), false)
            .expect_err("System32 must be blocked");
        assert_eq!(block.kind, PathBlockKind::WindowsDir);
        assert!(!block.overridable);
        assert!(
            guard.check(&windows.join("System32"), true).is_err(),
            "Windows cannot be overridden"
        );

        let drive_root = Path::new(r"C:\");
        let block = guard
            .check(drive_root, false)
            .expect_err("drive root must be blocked");
        assert_eq!(block.kind, PathBlockKind::DriveRoot);

        let program_data = PathBuf::from(
            std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".to_owned()),
        );
        let block = guard
            .check(&program_data.join("SorterTest"), true)
            .expect_err("ProgramData is never allowed");
        assert_eq!(block.kind, PathBlockKind::ProgramData);

        let program_files = PathBuf::from(
            std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".to_owned()),
        );
        let block = guard
            .check(&program_files.join("SorterTest"), false)
            .expect_err("Program Files blocked by default");
        assert_eq!(block.kind, PathBlockKind::ProgramFiles);
        assert!(block.overridable);
        assert!(
            guard.check(&program_files.join("SorterTest"), true).is_ok(),
            "Program Files may be allowed explicitly"
        );

        let profile = PathBuf::from(
            std::env::var("USERPROFILE").unwrap_or_else(|_| r"C:\Users\admin".to_owned()),
        );
        let block = guard
            .check(&profile, false)
            .expect_err("profile root must be blocked");
        assert_eq!(block.kind, PathBlockKind::UserProfile);
        assert!(
            guard.check(&profile.join("Downloads"), false).is_ok(),
            "profile subfolders are allowed"
        );

        let users_root =
            Path::new(&std::env::var("SystemDrive").unwrap_or_else(|_| r"C:".to_owned()))
                .join("Users");
        let block = guard
            .check(&users_root, false)
            .expect_err("C:\\Users must be blocked");
        assert_eq!(block.kind, PathBlockKind::UserProfile);

        let recycle = drive_root.join("$Recycle.Bin");
        let block = guard
            .check(&recycle, false)
            .expect_err("Recycle Bin must be blocked");
        assert_eq!(block.kind, PathBlockKind::SystemName);
    }

    #[cfg(unix)]
    #[test]
    fn unix_system_paths_are_blocked() {
        let base = tempfile::tempdir().expect("tempdir");
        let guard = PathGuard::new(base.path().join("appdata"));
        assert_eq!(
            guard.check(Path::new("/"), false).expect_err("root").kind,
            PathBlockKind::RootDir
        );
        assert_eq!(
            guard
                .check(Path::new("/home"), false)
                .expect_err("home")
                .kind,
            PathBlockKind::HomeDir
        );
        for root in ["/etc", "/usr", "/var", "/etc/passwd", "/usr/local/bin"] {
            assert!(
                guard.check(Path::new(root), false).is_err(),
                "{root} must be blocked"
            );
        }
        assert!(guard
            .check(Path::new("/home/someone/Downloads"), false)
            .is_ok());
        assert!(guard.check(Path::new("/tmp/sorter-test"), false).is_ok());
    }
}
