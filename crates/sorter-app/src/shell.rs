//! Opening items with the system file manager and revealing them in a folder.
//!
//! Read-only shell integration: paths are passed as separate arguments (no
//! shell interpolation). Errors are returned as plain strings for the UI.

use std::path::Path;

/// Opens a file with its default application or a folder in the file manager.
pub fn open_path(path: &Path) -> Result<(), String> {
    platform::open(path)
}

/// Shows an item in its parent folder (selecting it when the platform allows).
pub fn reveal_in_folder(path: &Path) -> Result<(), String> {
    platform::reveal(path)
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    pub(super) fn open(path: &Path) -> Result<(), String> {
        Command::new("explorer.exe")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    pub(super) fn reveal(path: &Path) -> Result<(), String> {
        // `explorer.exe` expects `/select,"<path>"` as a single argument; the
        // standard quoting of `arg` would escape the quotes, so use raw_arg.
        let mut command = Command::new("explorer.exe");
        command.raw_arg(format!("/select,\"{}\"", path.display()));
        command.spawn().map(|_| ()).map_err(|err| err.to_string())
    }
}

#[cfg(not(windows))]
mod platform {
    use super::*;
    use std::process::Command;

    pub(super) fn open(path: &Path) -> Result<(), String> {
        Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    pub(super) fn reveal(path: &Path) -> Result<(), String> {
        // xdg-open cannot select an item inside a folder; open its parent.
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(path);
        open(parent)
    }
}
