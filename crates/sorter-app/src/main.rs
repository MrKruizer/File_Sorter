#![deny(unsafe_code)]

slint::include_modules!();

mod controller;
mod duplicates_view;
mod folder_picker;
mod i18n;
mod journal_view;
mod ocr_view;
mod overview_view;
mod search_view;
mod settings_form;
mod shell;

use controller::Controller;
use std::rc::Rc;

fn main() -> Result<(), slint::PlatformError> {
    let portable = std::env::args_os()
        .skip(1)
        .any(|arg| arg == std::ffi::OsStr::new("--portable"));
    let app = AppWindow::new()?;
    let controller = Rc::new(Controller::new(portable));
    controller.bind(&app);
    app.run()
}
