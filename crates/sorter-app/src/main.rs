#![deny(unsafe_code)]

slint::include_modules!();

mod controller;
mod folder_picker;
mod i18n;
mod journal_view;
mod overview_view;
mod search_view;
mod settings_form;
mod shell;

use controller::Controller;
use std::rc::Rc;

fn main() -> Result<(), slint::PlatformError> {
    let app = AppWindow::new()?;
    let controller = Rc::new(Controller::new());
    controller.bind(&app);
    app.run()
}
