#![deny(unsafe_code)]
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

slint::include_modules!();

mod autostart;
mod controller;
mod duplicates_view;
mod folder_picker;
mod headless;
mod i18n;
mod journal_view;
mod ocr_view;
mod overview_view;
mod safety_view;
mod search_view;
mod settings_form;
mod shell;
#[cfg(test)]
mod ui_snapshots;

use controller::Controller;
use std::ffi::{OsStr, OsString};
use std::rc::Rc;

fn main() -> Result<(), slint::PlatformError> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let portable = args.iter().any(|arg| arg == OsStr::new("--portable"));
    if args
        .iter()
        .any(|arg| arg == OsStr::new("--autosort") || arg == OsStr::new("--headless"))
    {
        std::process::exit(headless::run_cli(&args, portable));
    }
    let app = AppWindow::new()?;
    let controller = Rc::new(Controller::new(portable));
    controller.bind(&app);
    app.run()
}
