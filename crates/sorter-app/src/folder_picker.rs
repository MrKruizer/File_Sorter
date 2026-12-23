//! Native folder selection dialog.
//!
//! Windows uses the system folder browser (`SHBrowseForFolderW`, available on
//! Windows 7–11). Other platforms try `zenity` / `kdialog` and fall back to the
//! manual path field when neither is installed.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickFolderOutcome {
    Selected(PathBuf),
    Cancelled,
    Unavailable(String),
}

/// Opens the native folder picker. `initial` is used as the starting folder
/// when it exists.
pub fn pick_folder(title: &str, initial: Option<&Path>) -> PickFolderOutcome {
    platform::pick(title, initial)
}

#[cfg(windows)]
mod platform {
    #![allow(unsafe_code)]

    use super::PickFolderOutcome;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::path::{Path, PathBuf};

    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows_sys::Win32::UI::Shell::{
        SHBrowseForFolderW, SHGetPathFromIDListW, BFFM_INITIALIZED, BFFM_SETSELECTIONW,
        BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SendMessageW};

    // `windows-sys` 0.61 imports CoTaskMemFree from combase.dll, which does
    // not exist on Windows 7. ole32.dll exports it on Windows 7-11, so link it
    // there directly to keep the legacy build compatible with Windows 7.
    #[link(name = "ole32")]
    extern "system" {
        fn CoTaskMemFree(pv: *const core::ffi::c_void);
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Preselects the starting folder when the shell dialog is initialized.
    unsafe extern "system" fn browse_callback(
        hwnd: HWND,
        message: u32,
        _lparam: LPARAM,
        data: LPARAM,
    ) -> i32 {
        if message == BFFM_INITIALIZED && data != 0 {
            SendMessageW(hwnd, BFFM_SETSELECTIONW, 1usize, data);
        }
        0
    }

    pub(super) fn pick(title: &str, initial: Option<&Path>) -> PickFolderOutcome {
        // SAFETY: every Win32 call below is made with initialized, properly
        // sized buffers living for the duration of the call; the PIDL returned
        // by SHBrowseForFolderW is freed exactly once with CoTaskMemFree.
        unsafe {
            let com_init = CoInitializeEx(
                std::ptr::null(),
                (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
            );
            let com_initialized = com_init >= 0;

            let title_wide = wide(title);
            let initial_wide = initial
                .filter(|path| path.is_dir())
                .map(|path| wide(&path.to_string_lossy()));
            let mut display_name = vec![0u16; 260];
            let browse = BROWSEINFOW {
                hwndOwner: GetForegroundWindow(),
                pidlRoot: std::ptr::null_mut(),
                pszDisplayName: display_name.as_mut_ptr(),
                lpszTitle: title_wide.as_ptr(),
                ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
                lpfn: Some(browse_callback),
                lParam: initial_wide
                    .as_ref()
                    .map_or(0, |buffer| buffer.as_ptr() as LPARAM),
                iImage: 0,
            };
            let pidl = SHBrowseForFolderW(&browse);
            let outcome = if pidl.is_null() {
                PickFolderOutcome::Cancelled
            } else {
                let mut path_buffer = vec![0u16; 32768];
                let ok = SHGetPathFromIDListW(pidl, path_buffer.as_mut_ptr());
                CoTaskMemFree(pidl as *const core::ffi::c_void);
                if ok == 0 {
                    PickFolderOutcome::Unavailable(
                        "SHGetPathFromIDListW failed to resolve the selected folder".to_owned(),
                    )
                } else {
                    let len = path_buffer
                        .iter()
                        .position(|&unit| unit == 0)
                        .unwrap_or(path_buffer.len());
                    if len == 0 {
                        PickFolderOutcome::Cancelled
                    } else {
                        let path = PathBuf::from(OsString::from_wide(&path_buffer[..len]));
                        if path.as_os_str().is_empty() {
                            PickFolderOutcome::Cancelled
                        } else {
                            PickFolderOutcome::Selected(path)
                        }
                    }
                }
            };
            if com_initialized {
                CoUninitialize();
            }
            outcome
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use super::PickFolderOutcome;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    fn run(program: &str, args: &[&str]) -> Option<Result<PickFolderOutcome, String>> {
        match Command::new(program).args(args).output() {
            Ok(output) => {
                if output.status.success() {
                    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                    if text.is_empty() {
                        Some(Ok(PickFolderOutcome::Cancelled))
                    } else {
                        Some(Ok(PickFolderOutcome::Selected(PathBuf::from(text))))
                    }
                } else {
                    // Non-zero exit usually means the user cancelled the dialog.
                    Some(Ok(PickFolderOutcome::Cancelled))
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => Some(Err(err.to_string())),
        }
    }

    pub(super) fn pick(title: &str, initial: Option<&Path>) -> PickFolderOutcome {
        let initial_text = initial
            .filter(|path| path.is_dir())
            .map(|path| path.to_string_lossy().into_owned());

        let mut zenity_args: Vec<&str> = vec!["--file-selection", "--directory", "--title", title];
        if let Some(initial) = &initial_text {
            zenity_args.push("--filename");
            zenity_args.push(initial);
        }
        if let Some(result) = run("zenity", &zenity_args) {
            return result.unwrap_or_else(PickFolderOutcome::Unavailable);
        }

        let start = initial_text.as_deref().unwrap_or(".");
        if let Some(result) = run(
            "kdialog",
            &["--getexistingdirectory", start, "--title", title],
        ) {
            return result.unwrap_or_else(PickFolderOutcome::Unavailable);
        }

        PickFolderOutcome::Unavailable(
            "neither zenity nor kdialog is installed; enter the path manually".to_owned(),
        )
    }
}
